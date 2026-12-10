//! The server's state: it owns the session document, applies patches and
//! commands to it (from HTTP and WebSocket alike), saves and loads the rig
//! and scenes, and hands every new document to the engine.

use serde_json::{Value, json};
use spatial_engine::{Command, Engine, Session, Telemetry, merge_patch};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tokio::sync::broadcast;

pub struct Paths {
    /// The AI_Audio repo root.
    pub root: PathBuf,
    /// `spatial/control/state/rig.json` (gitignored).
    pub rig: PathBuf,
    /// `outputs/spatial/scenes/`.
    pub scenes: PathBuf,
}

pub struct App {
    pub doc: Mutex<Value>,
    pub engine: Engine,
    /// Outbound WebSocket frames: `state` patches and `telemetry`.
    pub tx: broadcast::Sender<String>,
    pub telemetry: Mutex<Telemetry>,
    pub paths: Paths,
}

/// An error with its HTTP status.
pub type Fail = (u16, String);

fn bad(msg: impl Into<String>) -> Fail {
    (400, msg.into())
}

const AUDIO_EXT: [&str; 8] = ["flac", "wav", "mp3", "aiff", "aif", "ogg", "m4a", "opus"];

impl App {
    /// The startup document: defaults, plus the saved rig if there is one.
    pub fn initial_doc(paths: &Paths) -> Value {
        let mut doc = Session::default_value();
        if let Ok(text) = std::fs::read_to_string(&paths.rig) {
            match serde_json::from_str::<Value>(&text) {
                Ok(rig) => {
                    let mut next = doc.clone();
                    merge_patch(&mut next, &json!({ "rig": rig }));
                    match Session::from_value(&next) {
                        Ok(_) => doc = next,
                        Err(e) => eprintln!("ignoring {}: {e}", paths.rig.display()),
                    }
                }
                Err(e) => eprintln!("ignoring {}: {e}", paths.rig.display()),
            }
        }
        doc
    }

    pub fn doc(&self) -> Value {
        self.doc.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Merge-patch the document; on success the engine gets the whole new
    /// document, every client gets the patch, and a changed rig is saved.
    pub fn patch(&self, patch: &Value, by: &str) -> Result<Value, Fail> {
        if !patch.is_object() {
            return Err(bad("a patch is a JSON object"));
        }
        self.commit(
            |doc| merge_patch(doc, patch),
            json!({"channel": "state", "patch": patch, "by": by}),
        )
    }

    /// Replace one top-level half (`rig` or `scene`) whole, over its defaults;
    /// clients get the full document.
    fn replace(&self, key: &str, value: Value, by: &str) -> Result<Value, Fail> {
        let mut half = Session::default_value()[key].clone();
        merge_patch(&mut half, &value);
        self.commit(|doc| doc[key] = half, json!({"channel": "state", "by": by}))
    }

    /// Edit, validate, store, hand to the engine, save a changed rig, and
    /// broadcast `msg` (the full document is added when it has no patch).
    fn commit(&self, edit: impl FnOnce(&mut Value), mut msg: Value) -> Result<Value, Fail> {
        let mut doc = self.doc.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = doc.clone();
        edit(&mut next);
        let session = Session::from_value(&next).map_err(bad)?;
        let rig_changed = next["rig"] != doc["rig"];
        *doc = next.clone();
        drop(doc);
        self.engine.apply(session);
        if rig_changed {
            self.save_rig(&next["rig"]).map_err(|e| (500, e))?;
        }
        if msg.get("patch").is_none() {
            msg["doc"] = next.clone();
        }
        let _ = self.tx.send(msg.to_string());
        Ok(next)
    }

    fn save_rig(&self, rig: &Value) -> Result<(), String> {
        if let Some(dir) = self.paths.rig.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let text = serde_json::to_string_pretty(rig).map_err(|e| e.to_string())?;
        std::fs::write(&self.paths.rig, text + "\n").map_err(|e| format!("save rig: {e}"))
    }

    fn heard(&self) -> f64 {
        self.telemetry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pos_heard_s
    }

    /// A file argument: absolute, or relative to the repo root.
    fn resolve(&self, p: &str) -> PathBuf {
        let p = Path::new(p);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.paths.root.join(p)
        }
    }

    fn scene_path(&self, name: &str) -> Result<PathBuf, Fail> {
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            || name.starts_with('.')
        {
            return Err(bad("a scene name uses letters, digits, '-', '_' and '.'"));
        }
        Ok(self.paths.scenes.join(format!("{name}.scene.json")))
    }

    /// Blocking (engine round-trips): call from a blocking thread.
    pub fn command(&self, name: &str, args: &Value, by: &str) -> Result<Value, Fail> {
        let s = |k: &str| args.get(k).and_then(Value::as_str);
        match name {
            "play" => self.patch(&json!({"transport": {"playing": true}}), by),
            "pause" => self.patch(
                &json!({"transport": {"playing": false, "pos_s": self.heard()}}),
                by,
            ),
            "seek" => {
                let pos = args
                    .get("pos_s")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| bad("seek needs pos_s"))?;
                self.patch(&json!({"transport": {"pos_s": pos}}), by)
            }
            "panic" => {
                self.engine.command(Command::Panic).map_err(|e| (500, e))?;
                self.patch(
                    &json!({"transport": {"playing": false, "pos_s": self.heard()}}),
                    by,
                )
            }
            "rescan" => self.engine.command(Command::Rescan).map_err(|e| (500, e)),
            "identify" => {
                let o = s("output").ok_or_else(|| bad("identify needs output"))?;
                self.engine
                    .command(Command::Identify(o.into()))
                    .map_err(bad)
            }
            "load" => self.load(args, by),
            "save" => {
                let doc = self.doc();
                self.save_rig(&doc["rig"]).map_err(|e| (500, e))?;
                let mut out = json!({"rig": self.paths.rig});
                if let Some(n) = s("scene") {
                    let p = self.scene_path(n)?;
                    std::fs::create_dir_all(&self.paths.scenes)
                        .map_err(|e| (500, e.to_string()))?;
                    let text = serde_json::to_string_pretty(&doc["scene"]).unwrap_or_default();
                    std::fs::write(&p, text + "\n").map_err(|e| (500, e.to_string()))?;
                    out["scene"] = json!(p);
                }
                Ok(out)
            }
            "calibrate" | "verify" | "soak" => {
                Err((501, format!("{name}: not implemented (phase 2)")))
            }
            _ => Err((404, format!("unknown command {name:?}"))),
        }
    }

    /// `load {file}` / `{files: [...]}` / `{generator, ...}` sets the scene's
    /// source (routes back to automatic, transport stopped at 0);
    /// `{scene: name}` loads a saved scene; `{rig: true}` reloads rig.json.
    fn load(&self, args: &Value, by: &str) -> Result<Value, Fail> {
        if let Some(name) = args.get("scene").and_then(Value::as_str) {
            let p = self.scene_path(name)?;
            let text =
                std::fs::read_to_string(&p).map_err(|e| (404, format!("{}: {e}", p.display())))?;
            let v: Value = serde_json::from_str(&text).map_err(|e| bad(e.to_string()))?;
            self.patch(&json!({"transport": {"playing": false, "pos_s": 0}}), by)?;
            return self.replace("scene", v, by);
        }
        if args.get("rig").is_some() {
            let text =
                std::fs::read_to_string(&self.paths.rig).map_err(|e| (404, e.to_string()))?;
            let v: Value = serde_json::from_str(&text).map_err(|e| bad(e.to_string()))?;
            return self.replace("rig", v, by);
        }
        let mut src = json!({});
        if let Some(g) = args.get("generator") {
            src = args.clone();
            src["generator"] = g.clone();
        } else {
            let files: Vec<String> = match (args.get("file"), args.get("files")) {
                (Some(Value::String(f)), _) => vec![f.clone()],
                (_, Some(Value::Array(fs))) => fs
                    .iter()
                    .filter_map(|f| f.as_str().map(String::from))
                    .collect(),
                _ => return Err(bad("load needs file, files, generator, scene or rig")),
            };
            let mut abs = vec![];
            for f in files {
                let p = self.resolve(&f);
                if !p.is_file() {
                    return Err(bad(format!("not a file: {}", p.display())));
                }
                abs.push(p.to_string_lossy().into_owned());
            }
            src["files"] = json!(abs);
        }
        self.patch(
            &json!({"scene": {"sources": [src], "routes": []}, "transport": {"playing": false, "pos_s": 0}}),
            by,
        )
    }

    /// Directory listing for the file browser, only under `outputs/` and
    /// `audio-data/`.
    pub fn files(&self, dir: Option<&str>) -> Result<Value, Fail> {
        let roots: Vec<PathBuf> = ["outputs", "audio-data"]
            .iter()
            .filter_map(|r| self.paths.root.join(r).canonicalize().ok())
            .collect();
        let want = self.resolve(dir.unwrap_or("outputs"));
        let dir = want
            .canonicalize()
            .map_err(|e| (404, format!("{}: {e}", want.display())))?;
        if !roots.iter().any(|r| dir.starts_with(r)) {
            return Err((
                403,
                "the file browser reads only under outputs/ and audio-data/".into(),
            ));
        }
        let mut entries = vec![];
        for e in std::fs::read_dir(&dir)
            .map_err(|e| (500, e.to_string()))?
            .flatten()
        {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            let audio = Path::new(&name).extension().is_some_and(|x| {
                AUDIO_EXT.contains(&x.to_string_lossy().to_ascii_lowercase().as_str())
            });
            if meta.is_dir() || audio {
                entries.push(json!({"name": name, "dir": meta.is_dir(), "size": meta.len()}));
            }
        }
        entries.sort_by_key(|e| {
            (
                !e["dir"].as_bool().unwrap_or(false),
                e["name"].as_str().unwrap_or("").to_lowercase(),
            )
        });
        Ok(json!({"dir": dir, "entries": entries}))
    }

    /// Every telemetry frame: keep the latest, broadcast it, and stop the
    /// transport at the end of a non-looping file.
    pub fn on_telemetry(&self, t: Telemetry) {
        let ended = t.playing
            && t.duration_s.is_some_and(|d| t.pos_heard_s >= d)
            && !self.doc()["transport"]["loop"].as_bool().unwrap_or(false);
        let mut msg = serde_json::to_value(&t).unwrap_or_default();
        msg["channel"] = json!("telemetry");
        *self.telemetry.lock().unwrap_or_else(|e| e.into_inner()) = t;
        let _ = self.tx.send(msg.to_string());
        if ended {
            let _ = self.patch(
                &json!({"transport": {"playing": false, "pos_s": 0}}),
                "engine",
            );
        }
    }
}
