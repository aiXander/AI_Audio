//! The server's state: it owns the session document, applies patches and
//! commands to it (from HTTP and WebSocket alike), saves and loads the rig
//! and scenes, and hands every new document to the engine.

use serde_json::{Value, json};
use spatial_engine::{Command, Engine, MeasureSpec, Session, Telemetry, merge_patch};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tokio::sync::broadcast;

pub struct Paths {
    /// The AI_Audio repo root.
    pub root: PathBuf,
    /// `spatial/control/state/rig.json` (gitignored; `--state` moves it).
    pub rig: PathBuf,
    /// `outputs/spatial/scenes/`.
    pub scenes: PathBuf,
    /// `outputs/spatial/measure/`: one folder per "Measure gap" run.
    pub measure: PathBuf,
    /// The page (`spatial/control/page/`), read per request.
    pub page: PathBuf,
    /// The studio's UI kit (`sa3lab/ui/`), served read-only at `/sa3/ui/`.
    pub kit: PathBuf,
}

pub struct App {
    pub doc: Mutex<Value>,
    pub engine: Engine,
    /// Outbound WebSocket frames: `state` patches and `telemetry`.
    pub tx: broadcast::Sender<String>,
    pub telemetry: Mutex<Telemetry>,
    /// The last telemetry frame as JSON: each broadcast carries only the
    /// merge-patch difference from it (`latest_telemetry` gives the whole).
    last_tele: Mutex<Value>,
    pub paths: Paths,
    pub bt: crate::bt::Bluetooth,
}

/// An error with its HTTP status.
pub type Fail = (u16, String);

fn bad(msg: impl Into<String>) -> Fail {
    (400, msg.into())
}

const AUDIO_EXT: [&str; 8] = ["flac", "wav", "mp3", "aiff", "aif", "ogg", "m4a", "opus"];

impl App {
    pub fn new(doc: Value, engine: Engine, tx: broadcast::Sender<String>, paths: Paths) -> App {
        App {
            doc: Mutex::new(doc),
            engine,
            tx,
            telemetry: Mutex::new(Default::default()),
            last_tele: Mutex::new(json!({})),
            paths,
            bt: Default::default(),
        }
    }

    /// The whole latest telemetry frame, for a client that connects or
    /// fell behind the broadcast.
    pub fn latest_telemetry(&self) -> String {
        let mut v = self
            .last_tele
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        v["channel"] = json!("telemetry");
        v.to_string()
    }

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

    /// Set whole values at dotted paths (`rig.outputs`, `scene.routes`) in
    /// one commit: what a merge patch can't do (reorder or rename keys).
    fn put(&self, sets: &Value, by: &str) -> Result<Value, Fail> {
        let sets = sets
            .as_array()
            .ok_or_else(|| bad("put needs sets: [[\"rig.outputs\", {…}], …]"))?;
        let mut edits = vec![];
        for s in sets {
            let (Some(path), Some(v)) = (s.get(0).and_then(Value::as_str), s.get(1)) else {
                return Err(bad("each set is [\"dotted.path\", value]"));
            };
            let keys: Vec<String> = path.split('.').map(String::from).collect();
            if !matches!(keys[0].as_str(), "rig" | "scene" | "transport") || keys.len() < 2 {
                return Err(bad(format!(
                    "put: {path:?} is not under rig, scene or transport"
                )));
            }
            edits.push((keys, v.clone()));
        }
        self.commit(
            |doc| {
                for (keys, v) in edits {
                    let mut at = &mut *doc;
                    for k in &keys[..keys.len() - 1] {
                        if !at[k.as_str()].is_object() {
                            at[k.as_str()] = json!({});
                        }
                        at = &mut at[k.as_str()];
                    }
                    at[keys[keys.len() - 1].as_str()] = v;
                }
            },
            json!({"channel": "state", "by": by}),
        )
    }

    /// Saved scene names, newest first.
    pub fn scenes(&self) -> Value {
        let mut v: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(&self.paths.scenes)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let stem = name.strip_suffix(".scene.json")?.to_string();
                Some((e.metadata().ok()?.modified().ok()?, stem))
            })
            .collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.0));
        json!(v.into_iter().map(|x| x.1).collect::<Vec<_>>())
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
            "unpanic" => self.engine.command(Command::Unpanic).map_err(|e| (500, e)),
            "rescan" => self.engine.command(Command::Rescan).map_err(|e| (500, e)),
            // Connect a paired Bluetooth speaker, wait for macOS to list its
            // audio device, then open any stream waiting for it.
            "bt_connect" => {
                let addr = s("address").ok_or_else(|| bad("bt_connect needs address"))?;
                self.bt.connect(addr).map_err(|e| (502, e))?;
                if let Some(name) = s("name") {
                    crate::bt::wait_listed(name);
                }
                self.engine.command(Command::Rescan).map_err(|e| (500, e))?;
                Ok(json!({"connected": addr}))
            }
            // A device's own macOS output volume (a Bluetooth speaker's hardware volume), 0–1.
            "volume" => {
                let dev = s("device").ok_or_else(|| bad("volume needs device"))?;
                let v = args
                    .get("value")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| bad("volume needs value 0–1"))?;
                if !spatial_engine::devices::set_volume(dev, v as f32) {
                    return Err(bad(format!("{dev:?} has no settable volume")));
                }
                Ok(json!({"volume": v}))
            }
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
            "click" => {
                let on = args.get("on").and_then(Value::as_bool).unwrap_or(true);
                if on {
                    self.stop_transport(by)?;
                }
                let bpm = args.get("bpm").and_then(Value::as_f64).unwrap_or(60.0);
                self.engine
                    .command(Command::Click(on.then_some(bpm)))
                    .map_err(bad)
            }
            "measure" => {
                let doc = self.doc();
                let mic = doc["rig"]["mic"].as_str().unwrap_or("").to_string();
                let outputs = args
                    .get("outputs")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                self.stop_transport(by)?;
                let dir = self.paths.measure.join(stamp());
                self.engine
                    .command(Command::Measure(MeasureSpec {
                        mic,
                        outputs,
                        seconds: args.get("seconds").and_then(Value::as_f64).unwrap_or(4.0),
                        dir: Some(dir),
                    }))
                    .map_err(bad)
            }
            "put" => self.put(args.get("sets").unwrap_or(&Value::Null), by),
            "calibrate" | "verify" | "soak" => {
                Err((501, format!("{name}: not implemented (phase 2)")))
            }
            _ => Err((404, format!("unknown command {name:?}"))),
        }
    }

    fn stop_transport(&self, by: &str) -> Result<(), Fail> {
        if self.doc()["transport"]["playing"].as_bool() == Some(true) {
            self.patch(
                &json!({"transport": {"playing": false, "pos_s": self.heard()}}),
                by,
            )?;
        }
        Ok(())
    }

    /// `load {file}` / `{files: [...]}` (+ optional `groups`) /
    /// `{generator, ...}` / `{input: device}` (a live input) sets the scene's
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
        } else if let Some(i) = args.get("input").and_then(Value::as_str) {
            src["input"] = json!(i);
        } else {
            let files: Vec<String> = match (args.get("file"), args.get("files")) {
                (Some(Value::String(f)), _) => vec![f.clone()],
                (_, Some(Value::Array(fs))) => fs
                    .iter()
                    .filter_map(|f| f.as_str().map(String::from))
                    .collect(),
                _ => {
                    return Err(bad(
                        "load needs file, files, generator, input, scene or rig",
                    ));
                }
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
            if let Some(g) = args.get("groups").filter(|g| g.is_array()) {
                src["groups"] = g.clone();
            }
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
        let mut now = serde_json::to_value(&t).unwrap_or_default();
        *self.telemetry.lock().unwrap_or_else(|e| e.into_inner()) = t;
        let patch = {
            let mut last = self.last_tele.lock().unwrap_or_else(|e| e.into_inner());
            // A client drops a diff older than the whole frame it was sent.
            now["seq"] = json!(last["seq"].as_u64().unwrap_or(0) + 1);
            let p = diff(&last, &now);
            *last = now;
            p
        };
        let _ = self
            .tx
            .send(json!({"channel": "telemetry", "patch": patch}).to_string());
        if ended {
            let _ = self.patch(
                &json!({"transport": {"playing": false, "pos_s": 0}}),
                "engine",
            );
        }
    }
}

/// The JSON merge patch (RFC 7386) that turns `a` into `b`: changed keys
/// only, `null` for a removed one (a `null` value counts as absent, which
/// is how the page reads a missing key anyway).
fn diff(a: &Value, b: &Value) -> Value {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => {
            let mut out = serde_json::Map::new();
            for (k, vb) in b {
                match a.get(k) {
                    Some(va) if va == vb => {}
                    Some(va) if va.is_object() && vb.is_object() => {
                        out.insert(k.clone(), diff(va, vb));
                    }
                    _ => {
                        out.insert(k.clone(), vb.clone());
                    }
                }
            }
            for k in a.keys().filter(|k| !b.contains_key(*k)) {
                out.insert(k.clone(), Value::Null);
            }
            Value::Object(out)
        }
        _ => b.clone(),
    }
}

/// `YYYYMMDD-HHMMSS` in UTC, for run folder names.
fn stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil_from_days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}
