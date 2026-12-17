//! The session document (spec 04 *The session document*): rig + scene +
//! transport, its defaults, JSON merge patch (RFC 7386) and validation, plus
//! the alignment math.
//!
//! The server keeps the document as a `serde_json::Value` (unknown keys kept
//! for other clients) and parses it into these types (unknown keys ignored)
//! to validate it and hand it to the engine.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Device kinds as CoreAudio reports them (`devices::kind_of`).
pub const KINDS: [&str; 6] = [
    "bluetooth",
    "wired",
    "builtin",
    "virtual",
    "aggregate",
    "unknown",
];
/// Outputs one device stream can carry (one DSP slot each).
pub const MAX_OUTPUTS_PER_DEVICE: usize = 8;
/// The delay line holds this much; `D` is clamped to it.
pub const MAX_DELAY_MS: f64 = 4000.0;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Session {
    pub rig: Rig,
    pub scene: Scene,
    pub transport: Transport,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Rig {
    pub sample_rate: u32,
    /// The calibration microphone (phase 2). Never a Bluetooth device.
    pub mic: Option<String>,
    /// Keyed by speaker name; order matters (auto-routing pairs groups with
    /// outputs in this order).
    pub outputs: IndexMap<String, Output>,
    /// Frames per output callback asked of every device; `None` = 2048 for
    /// files (absorbs jitter, costs nothing: files play ahead) and 256 with
    /// a live input (each frame of buffer is latency there; 128 for a wired
    /// DJ rig).
    pub buffer_frames: Option<u32>,
}

impl Default for Rig {
    fn default() -> Self {
        Rig {
            sample_rate: 44100,
            mic: None,
            outputs: IndexMap::new(),
            buffer_frames: None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Output {
    /// Exact device name as `GET /api/devices` lists it. Never a fallback.
    pub device: String,
    /// One (mono) or two (stereo) channel indices on the device, 0-based.
    pub channels: Vec<u16>,
    pub kind: Option<String>,
    pub enabled: bool,
    pub calibration: Option<Calibration>,
    /// Manual offset on top of calibration: + plays this output later.
    pub trim_ms: f64,
    pub trim_db: f64,
    /// Where it stands, metres from the listener: x to the right, y to the
    /// front. `None` = on the default ring ([`crate::pan::positions`]).
    pub pos: Option<[f64; 2]>,
}

impl Default for Output {
    fn default() -> Self {
        Output {
            device: String::new(),
            channels: vec![0, 1],
            kind: None,
            enabled: true,
            calibration: None,
            trim_ms: 0.0,
            trim_db: 0.0,
            pos: None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Calibration {
    /// `L`: engine hands a sample to the device → the mic hears it. Hand-set
    /// in phase 1; measured by `calibrate` in phase 2.
    pub latency_ms: f64,
    /// Level correction (≤ 0: attenuate louder speakers down to the quietest).
    pub level_db: f64,
    pub snr_db: Option<f64>,
    pub at: Option<String>,
    /// The output's stream epoch when measured; older than the live one = stale.
    pub stream_epoch: Option<u64>,
    pub low_cutoff_hz: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Scene {
    pub sources: Vec<SourceSpec>,
    /// Empty = auto: groups in order → enabled outputs in rig order.
    pub routes: Vec<Route>,
    /// Keyed by output name; a missing strip is the default strip.
    pub strips: IndexMap<String, Strip>,
    pub master_db: f64,
    /// Groups placed in the room, keyed by group label: such a group is
    /// panned over every enabled output by distance ([`crate::pan::dbap`])
    /// and its explicit routes are ignored.
    pub objects: IndexMap<String, Object>,
    /// Turn every placed group around the listener, one turn per this many
    /// beats; negative = counter-clockwise, 0 = still.
    pub spin: f64,
    /// Hand-set beat grid (tap tempo); `None` = the source's own grid.
    pub tempo: Option<Tempo>,
}

impl Default for Scene {
    fn default() -> Self {
        Scene {
            sources: vec![],
            routes: vec![],
            strips: IndexMap::new(),
            // Low for safety; run near 0 dB with the speakers turned down.
            master_db: -18.0,
            objects: IndexMap::new(),
            spin: 0.0,
            tempo: None,
        }
    }
}

/// A file stack (`files`: channels side by side, aligned at zero), a
/// generator (`generator`: `"click"` or `"pink"`) or a live input (`input`:
/// an input device's exact name, e.g. BlackHole carrying Spotify).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct SourceSpec {
    pub files: Vec<String>,
    pub generator: Option<String>,
    pub input: Option<String>,
    /// Generators: channel count (default 2).
    pub channels: Option<u16>,
    /// Click train tempo (default 120).
    pub bpm: Option<f64>,
    /// Generator peak level (default −18 dBFS).
    pub level_db: Option<f64>,
    /// Overrides the manifest / pair-in-order groups. Not part of the
    /// decode: changing it (splitting a stereo group) never reloads a file.
    pub groups: Option<Vec<Group>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Group {
    pub label: String,
    pub ch: Vec<u16>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Route {
    /// A group label.
    pub from: String,
    /// An output name.
    pub to: String,
    pub gain_db: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Strip {
    pub gain_db: f64,
    pub mute: bool,
    pub solo: bool,
    pub hp_hz: Option<f64>,
    pub lp_hz: Option<f64>,
    /// Wet amount, 0–1.
    pub reverb: f64,
    /// Beat-synced performance effects.
    pub fx: Fx,
}

/// A group placed on the room map.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Object {
    /// Metres from the listener: x right, y front.
    pub pos: [f64; 2],
    /// 0 = focused on the nearest speaker, 1 = the whole room.
    pub spread: f64,
}

impl Default for Object {
    fn default() -> Self {
        Object {
            pos: [0.0, 0.0],
            spread: 0.2,
        }
    }
}

/// A beat grid: `bpm`, and where beat 0 falls in the source (seconds).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Tempo {
    pub bpm: f64,
    pub beat0_s: f64,
}

/// The tempo-synced effects of one strip (ports of `sim/`'s). Each keeps its
/// settings while off, so a pad toggles `on` only.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Fx {
    pub tremolo: Tremolo,
    pub gate: Gate,
    pub sweep: Sweep,
}

/// Level swells once per `beats`; phases 0/120/240 on three speakers circle.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Tremolo {
    pub on: bool,
    pub beats: f64,
    pub depth: f64,
    pub phase_deg: f64,
}

impl Default for Tremolo {
    fn default() -> Self {
        Tremolo {
            on: false,
            beats: 4.0,
            depth: 1.0,
            phase_deg: 0.0,
        }
    }
}

/// A step sequencer on the level: `x` on, `.` off, one step per `step_beats`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Gate {
    pub on: bool,
    pub pattern: String,
    pub step_beats: f64,
}

impl Default for Gate {
    fn default() -> Self {
        Gate {
            on: false,
            pattern: "x..x..x...x..x..".into(),
            step_beats: 0.25,
        }
    }
}

/// A resonant low-pass opening and closing once per `beats` (log scale).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Sweep {
    pub on: bool,
    pub beats: f64,
    pub low_hz: f64,
    pub high_hz: f64,
    /// 0–1.
    pub resonance: f64,
    pub phase_deg: f64,
}

impl Default for Sweep {
    fn default() -> Self {
        Sweep {
            on: false,
            beats: 16.0,
            low_hz: 300.0,
            high_hz: 12000.0,
            resonance: 0.4,
            phase_deg: 0.0,
        }
    }
}

/// Longest gate pattern.
pub const MAX_PATTERN: usize = 64;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Transport {
    pub playing: bool,
    /// Where play starts (or the position a pause stopped at). While playing,
    /// the live position is telemetry's `pos_heard_s`.
    pub pos_s: f64,
    #[serde(rename = "loop")]
    pub looping: bool,
}

/// RFC 7386 JSON merge patch: objects merge recursively, `null` deletes a
/// key, anything else (arrays included) replaces whole.
pub fn merge_patch(target: &mut Value, patch: &Value) {
    let Value::Object(p) = patch else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(Default::default());
    }
    let t = target.as_object_mut().expect("made an object above");
    for (k, v) in p {
        if v.is_null() {
            t.remove(k);
        } else {
            merge_patch(t.entry(k.clone()).or_insert(Value::Null), v);
        }
    }
}

impl Session {
    /// The default document as JSON (the base every loaded rig/scene merges onto).
    pub fn default_value() -> Value {
        serde_json::to_value(Session::default()).expect("session serializes")
    }

    /// Parse and validate a whole document.
    pub fn from_value(v: &Value) -> Result<Session, String> {
        let s: Session =
            serde_json::from_value(v.clone()).map_err(|e| format!("invalid document: {e}"))?;
        s.validate()?;
        Ok(s)
    }

    pub fn validate(&self) -> Result<(), String> {
        let r = &self.rig;
        if !(8000..=192_000).contains(&r.sample_rate) {
            return Err(format!(
                "rig.sample_rate {} out of range 8000–192000",
                r.sample_rate
            ));
        }
        if let Some(b) = r.buffer_frames
            && !(32..=4096).contains(&b)
        {
            return Err(format!("rig.buffer_frames {b} out of range 32–4096"));
        }
        let mut per_device: IndexMap<&str, Vec<u16>> = IndexMap::new();
        for (name, o) in &r.outputs {
            let at = format!("rig.outputs.{name}");
            if name.is_empty() {
                return Err("an output needs a name".into());
            }
            if o.device.is_empty() {
                return Err(format!("{at}.device is empty"));
            }
            if o.channels.is_empty() || o.channels.len() > 2 {
                return Err(format!("{at}.channels must hold 1 or 2 channel indices"));
            }
            if let Some(k) = &o.kind
                && !KINDS.contains(&k.as_str())
            {
                return Err(format!("{at}.kind {k:?} is not one of {KINDS:?}"));
            }
            finite(&at, "trim_ms", o.trim_ms)?;
            if let Some(p) = o.pos {
                position(&at, p)?;
            }
            finite(&at, "trim_db", o.trim_db)?;
            if let Some(c) = &o.calibration {
                finite(&at, "calibration.latency_ms", c.latency_ms)?;
                finite(&at, "calibration.level_db", c.level_db)?;
                if c.latency_ms < 0.0 {
                    return Err(format!("{at}.calibration.latency_ms must be ≥ 0"));
                }
            }
            let used = per_device.entry(o.device.as_str()).or_default();
            for ch in &o.channels {
                if used.contains(ch) {
                    return Err(format!(
                        "{at}: channel {ch} of {:?} is already used by another output",
                        o.device
                    ));
                }
                used.push(*ch);
            }
        }
        let outputs_on = |dev: &str| r.outputs.values().filter(|o| o.device == dev).count();
        if let Some(dev) = per_device
            .keys()
            .find(|d| outputs_on(d) > MAX_OUTPUTS_PER_DEVICE)
        {
            return Err(format!(
                "at most {MAX_OUTPUTS_PER_DEVICE} outputs per device ({dev:?})"
            ));
        }

        let s = &self.scene;
        finite("scene", "master_db", s.master_db)?;
        if s.master_db > 12.0 {
            return Err("scene.master_db above +12 dB".into());
        }
        for (i, src) in s.sources.iter().enumerate() {
            let at = format!("scene.sources[{i}]");
            let kinds = [
                !src.files.is_empty(),
                src.generator.is_some(),
                src.input.is_some(),
            ];
            if kinds.iter().filter(|k| **k).count() != 1 {
                return Err(format!("{at}: give one of files, generator or input"));
            }
            if let Some(g) = &src.generator
                && g != "click"
                && g != "pink"
            {
                return Err(format!("{at}.generator {g:?}: use \"click\" or \"pink\""));
            }
            if src.input.as_ref().is_some_and(|i| i.is_empty()) {
                return Err(format!("{at}.input is empty"));
            }
            if src.input.is_some() && s.sources.len() > 1 {
                // One timeline: a live input's positions are capture time, a file's are its own.
                return Err(format!(
                    "{at}: a live input plays alone, remove the other sources"
                ));
            }
            if let Some(c) = src.channels
                && !(1..=32).contains(&c)
            {
                return Err(format!("{at}.channels out of range 1–32"));
            }
            if let Some(b) = src.bpm
                && !(20.0..=400.0).contains(&b)
            {
                return Err(format!("{at}.bpm out of range 20–400"));
            }
            for g in src.groups.iter().flatten() {
                if g.label.is_empty() || g.ch.is_empty() || g.ch.len() > 2 {
                    return Err(format!(
                        "{at}.groups: each group needs a label and 1–2 channels"
                    ));
                }
            }
        }
        for (i, rt) in s.routes.iter().enumerate() {
            if !r.outputs.contains_key(&rt.to) {
                return Err(format!("scene.routes[{i}].to {:?} is not an output", rt.to));
            }
            finite("scene.routes", "gain_db", rt.gain_db)?;
        }
        for (name, st) in &s.strips {
            let at = format!("scene.strips.{name}");
            finite(&at, "gain_db", st.gain_db)?;
            if st.gain_db > 12.0 {
                return Err(format!("{at}.gain_db above +12 dB"));
            }
            for (k, f) in [("hp_hz", st.hp_hz), ("lp_hz", st.lp_hz)] {
                if let Some(f) = f
                    && !(10.0..=20_000.0).contains(&f)
                {
                    return Err(format!("{at}.{k} out of range 10–20000 Hz"));
                }
            }
            if !(0.0..=1.0).contains(&st.reverb) {
                return Err(format!("{at}.reverb out of range 0–1"));
            }
            let fx = &st.fx;
            let beats = |k: &str, b: f64| {
                if (1.0 / 64.0..=256.0).contains(&b) {
                    Ok(())
                } else {
                    Err(format!("{at}.fx.{k} out of range 1/64–256 beats"))
                }
            };
            beats("tremolo.beats", fx.tremolo.beats)?;
            beats("gate.step_beats", fx.gate.step_beats)?;
            beats("sweep.beats", fx.sweep.beats)?;
            if !(0.0..=1.0).contains(&fx.tremolo.depth)
                || !(0.0..=1.0).contains(&fx.sweep.resonance)
            {
                return Err(format!("{at}.fx: depth and resonance are 0–1"));
            }
            finite(&at, "fx.tremolo.phase_deg", fx.tremolo.phase_deg)?;
            finite(&at, "fx.sweep.phase_deg", fx.sweep.phase_deg)?;
            let p = &fx.gate.pattern;
            if p.is_empty() || p.len() > MAX_PATTERN || !p.chars().all(|c| "xX.".contains(c)) {
                return Err(format!(
                    "{at}.fx.gate.pattern: 1–{MAX_PATTERN} steps of 'x' (on) and '.' (off)"
                ));
            }
            let (lo, hi) = (fx.sweep.low_hz, fx.sweep.high_hz);
            if !(20.0..=20_000.0).contains(&lo) || !(20.0..=20_000.0).contains(&hi) || lo >= hi {
                return Err(format!("{at}.fx.sweep: 20 ≤ low_hz < high_hz ≤ 20000"));
            }
        }
        for (label, ob) in &s.objects {
            let at = format!("scene.objects.{label}");
            position(&at, ob.pos)?;
            if !(0.0..=1.0).contains(&ob.spread) {
                return Err(format!("{at}.spread out of range 0–1"));
            }
        }
        finite("scene", "spin", s.spin)?;
        if s.spin != 0.0 && !(1.0..=256.0).contains(&s.spin.abs()) {
            return Err("scene.spin: 0 (still) or 1–256 beats per turn".into());
        }
        if let Some(t) = &s.tempo {
            if !(20.0..=400.0).contains(&t.bpm) {
                return Err("scene.tempo.bpm out of range 20–400".into());
            }
            finite("scene.tempo", "beat0_s", t.beat0_s)?;
        }
        finite("transport", "pos_s", self.transport.pos_s)?;
        if self.transport.pos_s < 0.0 {
            return Err("transport.pos_s must be ≥ 0".into());
        }
        Ok(())
    }
}

/// A room position: finite and within 50 m of the listener.
fn position(at: &str, p: [f64; 2]) -> Result<(), String> {
    if p.iter().all(|x| x.is_finite() && x.abs() <= 50.0) {
        Ok(())
    } else {
        Err(format!("{at}.pos must be two finite numbers within ±50 m"))
    }
}

fn finite(at: &str, key: &str, x: f64) -> Result<(), String> {
    if x.is_finite() {
        Ok(())
    } else {
        Err(format!("{at}.{key} must be a finite number"))
    }
}

/// The alignment of the enabled outputs (spec 04 *Engine rules*).
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Alignment {
    /// How long after the engine's write position everything is heard:
    /// heard position = write position − `base_ms`.
    pub base_ms: f64,
    /// Compensating delay `D` per enabled output.
    pub delay_ms: IndexMap<String, f64>,
}

/// `D = base − L + trim_ms` with `base = max(L − trim_ms)` over enabled
/// outputs. With every trim ≥ 0 this is the spec's `D = L_max − L + trim`
/// shifted by one constant for all outputs (same relative alignment); it
/// also never goes negative when a trim is negative. An output with no
/// calibration has `L = 0`.
pub fn alignment(rig: &Rig) -> Alignment {
    let lat = |o: &Output| o.calibration.as_ref().map_or(0.0, |c| c.latency_ms);
    let enabled = || rig.outputs.iter().filter(|(_, o)| o.enabled);
    let base_ms = enabled()
        .map(|(_, o)| lat(o) - o.trim_ms)
        .fold(f64::NEG_INFINITY, f64::max);
    let base_ms = if base_ms.is_finite() { base_ms } else { 0.0 };
    let delay_ms = enabled()
        .map(|(n, o)| {
            (
                n.clone(),
                (base_ms - lat(o) + o.trim_ms).clamp(0.0, MAX_DELAY_MS),
            )
        })
        .collect();
    Alignment { base_ms, delay_ms }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn merge_patch_follows_rfc7386() {
        let mut doc = Session::default_value();
        merge_patch(
            &mut doc,
            &json!({"rig": {"outputs": {"A": {"device": "BlackHole 2ch", "channels": [0]}}}}),
        );
        merge_patch(
            &mut doc,
            &json!({"rig": {"outputs": {"B": {"device": "BlackHole 2ch", "channels": [1]}}}}),
        );
        // Nested objects merge: A survives B's patch; untouched siblings stay.
        assert_eq!(doc["rig"]["outputs"]["A"]["channels"], json!([0]));
        assert_eq!(doc["rig"]["sample_rate"], json!(44100));
        // Arrays replace whole, they never merge element-wise.
        merge_patch(
            &mut doc,
            &json!({"rig": {"outputs": {"A": {"channels": [1, 0]}}}}),
        );
        merge_patch(
            &mut doc,
            &json!({"rig": {"outputs": {"A": {"channels": [0]}}}}),
        );
        assert_eq!(doc["rig"]["outputs"]["A"]["channels"], json!([0]));
        // null deletes the key.
        merge_patch(&mut doc, &json!({"rig": {"outputs": {"B": null}}}));
        assert!(doc["rig"]["outputs"].get("B").is_none());
        // Unknown keys survive in the document and are ignored by the parser.
        merge_patch(
            &mut doc,
            &json!({"page": {"tab": 2}, "scene": {"strips": {"A": {"x_future": 1}}}}),
        );
        assert_eq!(doc["page"]["tab"], json!(2));
        let s = Session::from_value(&doc).unwrap();
        assert_eq!(s.rig.outputs["A"].device, "BlackHole 2ch");
        assert_eq!(s.scene.master_db, -18.0);
        // A patch that breaks validation is caught by the parser.
        let mut bad = doc.clone();
        merge_patch(
            &mut bad,
            &json!({"rig": {"outputs": {"C": {"device": "BlackHole 2ch", "channels": [0]}}}}),
        );
        assert!(
            Session::from_value(&bad)
                .unwrap_err()
                .contains("already used")
        );
    }

    fn rig(outputs: &[(&str, f64, f64, bool)]) -> Rig {
        let mut r = Rig::default();
        for (i, (name, lat, trim, en)) in outputs.iter().enumerate() {
            r.outputs.insert(
                name.to_string(),
                Output {
                    device: format!("dev{i}"),
                    enabled: *en,
                    trim_ms: *trim,
                    calibration: Some(Calibration {
                        latency_ms: *lat,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            );
        }
        r
    }

    #[test]
    fn alignment_delays_the_faster_speakers() {
        // Every output must sound at base + trim after the write position:
        // D + L == base + trim. A sign error here desyncs every speaker.
        let cases = [
            rig(&[
                ("Hyperboom", 212.0, 0.0, true),
                ("SoundLink", 150.0, 0.0, true),
                ("Boom3", 300.0, 0.0, true),
            ]),
            rig(&[("A", 0.0, 120.0, true), ("B", 0.0, 0.0, true)]),
            rig(&[
                ("A", 200.0, -50.0, true),
                ("B", 180.0, 0.0, true),
                ("Off", 900.0, 0.0, false),
            ]),
        ];
        for r in &cases {
            let a = alignment(r);
            for (name, d) in &a.delay_ms {
                let o = &r.outputs[name];
                let l = o.calibration.as_ref().unwrap().latency_ms;
                assert!(*d >= 0.0, "{name}: negative delay {d}");
                assert!(
                    (d + l - (a.base_ms + o.trim_ms)).abs() < 1e-9,
                    "{name}: D+L != base+trim"
                );
            }
        }
        let a = alignment(&cases[0]);
        assert_eq!(
            (
                a.base_ms,
                a.delay_ms["Hyperboom"],
                a.delay_ms["SoundLink"],
                a.delay_ms["Boom3"]
            ),
            (300.0, 88.0, 150.0, 0.0)
        );
        // trim +120 delays exactly that output by 120 ms, the other not at all.
        let a = alignment(&cases[1]);
        assert_eq!(
            (a.base_ms, a.delay_ms["A"], a.delay_ms["B"]),
            (0.0, 120.0, 0.0)
        );
        // A disabled output neither gets a delay nor sets the base.
        let a = alignment(&cases[2]);
        assert!(!a.delay_ms.contains_key("Off"));
        assert_eq!(
            (a.base_ms, a.delay_ms["A"], a.delay_ms["B"]),
            (250.0, 0.0, 70.0)
        );
    }
}
