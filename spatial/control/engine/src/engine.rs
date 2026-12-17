//! The engine thread and its handle: the surface the server (and later
//! WZRD) talks to. Whole document in ([`Engine::apply`]), commands
//! ([`Engine::command`]), telemetry out (the receiver from
//! [`Engine::start`], about 20 Hz). The thread owns the device streams, the
//! decoded sources and the transport anchor, and converges the streams on
//! each new document.

use crate::beat::Grid;
use crate::clock::now_ns;
use crate::devices;
use crate::dsp::{Coefs, db};
use crate::live::LiveInput;
use crate::mic::{self, Gap, MicStream, Recording, Segment};
use crate::pan;
use crate::session::{Fx, Session, SourceSpec, Transport, alignment};
use crate::source::{self, Buffer, GroupInfo};
use crate::stream::{
    Anchor, BLOCK, BeatClock, DeviceStream, FxPlan, GatePlan, LIVE_BLOCK, Pan, RoutePlan, SlotPlan,
    SpinPhase, StreamPlan, SweepPlan, TremoloPlan,
};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(50);
/// Play starts this long after the compensation delay has been filled.
const PREROLL_NS: i64 = 150_000_000;
/// After "Measure gap" switches to the next output: time for the switch to
/// be heard (Bluetooth buffers included) before the mic listens.
const SETTLE_NS: i64 = 700_000_000;
/// Measure gap folds at one click per second.
const MEASURE_BPM: f64 = 60.0;

// The live input's latency controller (`State::step_live`). `E` (capture →
// render) starts safe and silent, is cut to the measured need after the
// first window, grows on a shortfall (with a wider margin) and shrinks when
// a whole window had spare headroom.
const LIVE_E0_NS: i64 = 400_000_000;
const LIVE_E_MAX_NS: i64 = 3_000_000_000;
/// Headroom ignored after a retune: plans with the old anchor are in flight.
const LIVE_SETTLE_NS: i64 = 150_000_000;
const LIVE_WARM_NS: i64 = 500_000_000;
const LIVE_WINDOW_NS: i64 = 4_000_000_000;
const LIVE_MARGIN0_NS: i64 = 1_500_000;
const LIVE_MARGIN_STEP_NS: i64 = 1_000_000;
const LIVE_MARGIN_MAX_NS: i64 = 30_000_000;
/// Shrink only past margin + this: each retune is a tiny skip.
const LIVE_SLACK_NS: i64 = 3_000_000;
/// The live beat grid: re-detected this often over the last this many seconds.
const LIVE_DETECT_EVERY_NS: i64 = 3_000_000_000;
const LIVE_DETECT_S: f64 = 12.0;

#[derive(Debug, Clone)]
pub enum Command {
    /// Mute every output within one block (post-delay), until the next
    /// play, click, identify, measurement or `Unpanic`.
    Panic,
    Unpanic,
    /// Re-enumerate devices; reopen missing or lost streams.
    Rescan,
    /// A one-second noise burst on this output only.
    Identify(String),
    /// Sync click on (bpm) or off: a click train on every enabled output
    /// in place of the scene, strip effects bypassed, mutes kept. Play
    /// turns it off.
    Click(Option<f64>),
    /// "Measure gap": the mic records the click while one output plays at a
    /// time; results arrive in telemetry's `measure`.
    Measure(MeasureSpec),
    /// `n` overview peaks of the scene's longest file (JSON array).
    Overview(usize),
}

#[derive(Debug, Clone, Default)]
pub struct MeasureSpec {
    /// Input device (the rig's mic). Never a Bluetooth device.
    pub mic: String,
    /// Outputs to measure, in order; empty = every enabled output.
    pub outputs: Vec<String>,
    /// Listening time per output once its click is heard.
    pub seconds: f64,
    /// Where `mic.wav`, `result.json` and `context.md` go; `None` = nowhere.
    pub dir: Option<PathBuf>,
}

enum Msg {
    Apply(Box<Session>),
    Cmd(Command, Sender<Result<Value, String>>),
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct OutputTelemetry {
    /// "ok", "missing", "lost", "disabled" or an error.
    pub status: String,
    pub kind: Option<String>,
    /// Peak since the last report, dBFS (keep-alive alone reads ≈ −60).
    pub peak_db: Option<f64>,
    pub underruns: u64,
    pub slips: u64,
    pub clock_ppm: Option<f64>,
    pub clock_residual_ms: Option<f64>,
    pub delay_ms: Option<f64>,
    pub stream_epoch: Option<u64>,
    /// The calibration was taken on an older stream.
    pub stale: bool,
    /// Where it stands (its `pos`, or the default ring), metres.
    pub pos: [f64; 2],
    /// How far ahead of the engine this device plays (buffer + the latency
    /// macOS reports), ms.
    pub lead_ms: Option<f64>,
}

/// The live input, while the scene has one.
#[derive(Serialize, Clone, Debug, Default)]
pub struct LiveTelemetry {
    pub input: String,
    /// "on air", "tuning" (the first half second, silent), "waiting for
    /// audio" (no callback yet), a warning that the device is muted in
    /// macOS, or an error.
    pub status: String,
    /// Captured → heard in the room (`E` + base), ms.
    pub latency_ms: f64,
    /// The engine's own share: `E` minus the slowest device's lead.
    pub engine_ms: f64,
    pub margin_ms: f64,
    /// Times an output read past the capture in steady play (each one
    /// widened the margin; catching up after a stream opens doesn't count).
    pub underruns: u64,
}

/// One group feeding one output: an explicit or automatic route, or a
/// placed group's share (`panned`, gain at its unspun position).
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Feed {
    pub from: String,
    pub to: String,
    pub gain_db: f64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub panned: bool,
    /// Position and blur of a placed group.
    #[serde(skip)]
    pan: Option<([f64; 2], f64)>,
}

/// The last (or running) "Measure gap".
#[derive(Serialize, Clone, Debug, Default)]
pub struct MeasureTelemetry {
    pub running: bool,
    /// 0–1.
    pub progress: f64,
    /// The output playing now.
    pub output: Option<String>,
    pub mic: Option<String>,
    pub gaps: Vec<Gap>,
    pub error: Option<String>,
    /// The run folder (mic.wav, result.json).
    pub dir: Option<String>,
    /// Unix ms when it finished.
    pub done_at: Option<u64>,
}

#[derive(Serialize, Clone, Debug)]
pub struct SourceTelemetry {
    pub status: String,
    pub channels: usize,
    pub duration_s: Option<f64>,
    pub groups: Vec<GroupInfo>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Telemetry {
    pub pos_heard_s: f64,
    pub playing: bool,
    pub panic: bool,
    /// Common latency: heard position = write position − base.
    pub base_ms: f64,
    /// Longest file in the scene; `None` for generators only.
    pub duration_s: Option<f64>,
    pub outputs: IndexMap<String, OutputTelemetry>,
    pub sources: Vec<SourceTelemetry>,
    /// The routes in effect: the scene's (or the automatic pairing) for
    /// unplaced groups, the panned shares of placed ones.
    pub routes: Vec<Feed>,
    /// The beat grid the effects and the spin follow (`None` = 120 bpm from 0).
    pub grid: Option<Grid>,
    /// How far the spin has turned the room at `pos_heard_s` (turns), and how
    /// fast it turns on from there while playing (turns per second).
    pub spin_turns: f64,
    pub spin_rate: f64,
    /// Microphone peak, dBFS, while it is open.
    pub mic: Option<f64>,
    /// Sync click tempo while it plays.
    pub click_bpm: Option<f64>,
    pub measure: Option<MeasureTelemetry>,
    pub live: Option<LiveTelemetry>,
}

pub struct Engine {
    tx: Sender<Msg>,
}

/// The scene position heard at host time `now` (frames, not wrapped by a loop).
fn heard_frames(a: &Anchor, sr: f64, now: i64) -> f64 {
    if a.playing {
        (a.pos0 as f64 + (now - a.host0_ns) as f64 * sr * 1e-9).max(a.pos0 as f64)
    } else {
        a.pos0 as f64
    }
}

impl Engine {
    /// Spawn the engine thread. Nothing opens until the first [`apply`](Self::apply).
    pub fn start() -> (Engine, Receiver<Telemetry>) {
        let (tx, rx) = mpsc::channel();
        let (tele_tx, tele_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("spatial-engine".into())
            .spawn(move || State::new(tele_tx).run(rx))
            .expect("spawn engine thread");
        (Engine { tx }, tele_rx)
    }

    /// Hand over the whole (validated) document; the engine diffs and converges.
    pub fn apply(&self, session: Session) {
        let _ = self.tx.send(Msg::Apply(Box::new(session)));
    }

    /// Run a command and wait for its result.
    pub fn command(&self, cmd: Command) -> Result<Value, String> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(Msg::Cmd(cmd, tx))
            .map_err(|_| "engine stopped".to_string())?;
        rx.recv().map_err(|_| "engine stopped".to_string())?
    }

    /// A fresh device enumeration (safe from any thread).
    pub fn devices() -> Vec<devices::DeviceInfo> {
        devices::list()
    }
}

/// (label, index into the plan's sources, channels).
type ResolvedGroup = (String, usize, Vec<usize>);

enum SourceState {
    Loading,
    Ready(Arc<Buffer>),
    Failed(String),
}

struct SourceSlot {
    key: String,
    spec: SourceSpec,
    state: SourceState,
}

struct Click {
    bpm: f64,
    buf: Arc<Buffer>,
    anchor: Anchor,
}

struct Measure {
    mic: MicStream,
    rec: Recording,
    order: Vec<String>,
    /// Index into `order` of the output playing now.
    k: usize,
    /// Host time the current output started.
    seg_start: i64,
    segments: Vec<Segment>,
    seconds: f64,
    /// The click as it was before (bpm), restored afterwards.
    restore_click: Option<f64>,
    dir: Option<PathBuf>,
    mic_peak: f32,
}

/// A live input and its latency controller. The anchor puts the frame
/// captured at `t` at heard time `t + e + base`.
struct Live {
    input: LiveInput,
    /// Host time frame 0 was captured: newest estimate, and the one the
    /// anchor uses (taken at each retune).
    t_latest: Option<i64>,
    t0_ns: Option<i64>,
    e_ns: i64,
    margin_ns: i64,
    /// Silent until the first window has set `e`.
    ready: bool,
    /// The current headroom window began here (after a settle).
    win_start: i64,
    /// A shortfall before this (a stream just opened, with a lead nobody
    /// knew) only catches up: no underrun counted, no wider margin.
    widen_after: i64,
    win_min_ns: i64,
    underruns: u64,
    grid: Option<Grid>,
    next_detect: i64,
    /// The input is muted in macOS (checked once a second).
    muted: bool,
    next_mute_check: i64,
}

impl Live {
    fn new(input: LiveInput) -> Live {
        Live {
            input,
            t_latest: None,
            t0_ns: None,
            e_ns: LIVE_E0_NS,
            margin_ns: LIVE_MARGIN0_NS,
            ready: false,
            win_start: 0,
            widen_after: 0,
            win_min_ns: i64::MAX,
            underruns: 0,
            grid: None,
            next_detect: 0,
            muted: false,
            next_mute_check: 0,
        }
    }
}

struct State {
    session: Session,
    streams: IndexMap<String, DeviceStream>,
    /// Why a needed device has no stream.
    device_status: HashMap<String, String>,
    kinds: HashMap<String, String>,
    sources: Vec<SourceSlot>,
    load_tx: Sender<(String, Result<Buffer, String>)>,
    load_rx: Receiver<(String, Result<Buffer, String>)>,
    anchor: Anchor,
    transport: Option<Transport>,
    /// The spin's phase, and the anchor it was last re-based on.
    spin: SpinPhase,
    spin_anchor: Anchor,
    panic: bool,
    identify: HashMap<String, u64>,
    tele_tx: Sender<Telemetry>,
    /// Source of every anchor epoch (scene and click), so a switch between
    /// them always reads as a change to the callbacks.
    epochs: u64,
    click: Option<Click>,
    measure: Option<Measure>,
    last_measure: Option<MeasureTelemetry>,
    live: Option<Live>,
}

/// What a decode depends on: everything but the groups.
fn source_key(spec: &SourceSpec, sr: u32) -> String {
    let decode = SourceSpec {
        groups: None,
        ..spec.clone()
    };
    format!(
        "{sr}:{}",
        serde_json::to_string(&decode).unwrap_or_default()
    )
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl State {
    fn new(tele_tx: Sender<Telemetry>) -> State {
        let (load_tx, load_rx) = mpsc::channel();
        State {
            session: Session::default(),
            streams: IndexMap::new(),
            device_status: HashMap::new(),
            kinds: HashMap::new(),
            sources: vec![],
            load_tx,
            load_rx,
            anchor: Anchor::default(),
            spin: SpinPhase::default(),
            spin_anchor: Anchor::default(),
            transport: None,
            panic: false,
            identify: HashMap::new(),
            tele_tx,
            epochs: 0,
            click: None,
            measure: None,
            last_measure: None,
            live: None,
        }
    }

    fn next_epoch(&mut self) -> u64 {
        self.epochs += 1;
        self.epochs
    }

    fn run(mut self, rx: Receiver<Msg>) {
        let mut next_tick = Instant::now() + TICK;
        loop {
            match rx.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
                Ok(Msg::Apply(s)) => self.apply(*s),
                Ok(Msg::Cmd(c, reply)) => {
                    let _ = reply.send(self.command(c));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let mut loaded = false;
            while let Ok((key, res)) = self.load_rx.try_recv() {
                if let Some(s) = self.sources.iter_mut().find(|s| s.key == key) {
                    s.state = match res {
                        Ok(b) => SourceState::Ready(Arc::new(b)),
                        Err(e) => SourceState::Failed(e),
                    };
                    loaded = true;
                }
            }
            if loaded {
                self.reanchor(true);
                self.push_plans();
            }
            if Instant::now() >= next_tick {
                next_tick += TICK;
                if next_tick < Instant::now() {
                    next_tick = Instant::now() + TICK;
                }
                self.tick();
            }
        }
    }

    fn apply(&mut self, s: Session) {
        let sr_changed = s.rig.sample_rate != self.session.rig.sample_rate;
        self.session = s;
        if sr_changed {
            self.streams.clear();
            self.stop_click("the sample rate changed");
        }
        self.reconcile_sources();
        self.reconcile_streams(false);
        self.reanchor(false);
        self.push_plans();
    }

    fn command(&mut self, cmd: Command) -> Result<Value, String> {
        match cmd {
            Command::Panic => {
                self.panic = true;
                self.push_plans();
                Ok(json!({"panic": true}))
            }
            Command::Unpanic => {
                self.panic = false;
                self.push_plans();
                Ok(json!({"panic": false}))
            }
            Command::Rescan => {
                let list = devices::list();
                self.kinds = list
                    .iter()
                    .map(|d| (d.name.clone(), d.kind.clone()))
                    .collect();
                // A live input that failed to open or was lost opens again.
                let live_err = self
                    .live
                    .as_ref()
                    .is_some_and(|l| l.input.error.lock().is_ok_and(|e| e.is_some()));
                let reopen = |s: &SourceSlot| {
                    s.spec.input.is_some()
                        && (live_err || matches!(s.state, SourceState::Failed(_)))
                };
                if self.sources.iter().any(reopen) {
                    self.sources.retain(|s| !reopen(s));
                    self.reconcile_sources();
                    self.reanchor(true);
                }
                self.reconcile_streams(true);
                self.push_plans();
                Ok(serde_json::to_value(list).unwrap_or_default())
            }
            Command::Identify(name) => {
                let o = self
                    .session
                    .rig
                    .outputs
                    .get(&name)
                    .ok_or(format!("no output {name:?}"))?;
                if !o.enabled || !self.streams.contains_key(&o.device) {
                    return Err(format!("output {name:?} has no running stream"));
                }
                *self.identify.entry(name).or_default() += 1;
                self.panic = false; // asking for a sound means hearing it
                self.push_plans();
                Ok(json!({"identify": true}))
            }
            Command::Click(None) => {
                self.stop_click("stopped: the sync click was turned off");
                self.push_plans();
                Ok(json!({"click": false}))
            }
            Command::Click(Some(bpm)) => {
                if self.measure.is_some() {
                    return Err("a measurement is running".into());
                }
                self.start_click(bpm)?;
                self.panic = false;
                self.push_plans();
                Ok(json!({"click": bpm}))
            }
            Command::Measure(spec) => {
                self.panic = false;
                self.start_measure(spec)
            }
            Command::Overview(n) => Ok(self
                .sources
                .iter()
                .filter_map(|s| match &s.state {
                    SourceState::Ready(b) if !b.looped => Some(b),
                    _ => None,
                })
                .max_by_key(|b| b.frames)
                .map(|b| {
                    let v: Vec<f64> = source::overview(b, n)
                        .into_iter()
                        .map(|x| (x as f64 * 1000.0).round() / 1000.0)
                        .collect();
                    json!(v)
                })
                .unwrap_or(json!([]))),
        }
    }

    fn start_click(&mut self, bpm: f64) -> Result<(), String> {
        if !(20.0..=400.0).contains(&bpm) {
            return Err("bpm out of range 20–400".into());
        }
        let spec = SourceSpec {
            generator: Some("click".into()),
            channels: Some(1),
            bpm: Some(bpm),
            ..Default::default()
        };
        let buf = Arc::new(source::load(&spec, self.session.rig.sample_rate)?);
        let base_ns = (alignment(&self.session.rig).base_ms * 1e6).round() as i64;
        let anchor = Anchor {
            epoch: self.next_epoch(),
            playing: true,
            host0_ns: now_ns() + base_ns + PREROLL_NS,
            pos0: 0,
            base_ns,
            loop_frames: None,
        };
        self.click = Some(Click { bpm, buf, anchor });
        Ok(())
    }

    /// Click off; a running measurement ends with `why`.
    fn stop_click(&mut self, why: &str) {
        self.click = None;
        if let Some(m) = self.measure.take() {
            self.last_measure = Some(MeasureTelemetry {
                mic: Some(m.mic.name.clone()),
                error: Some(why.into()),
                ..Default::default()
            });
        }
    }

    fn start_measure(&mut self, spec: MeasureSpec) -> Result<Value, String> {
        if self.measure.is_some() {
            return Err("a measurement is already running".into());
        }
        if spec.mic.is_empty() {
            return Err("choose a microphone first (rig.mic)".into());
        }
        if self.kinds.get(&spec.mic).is_some_and(|k| k == "bluetooth") {
            return Err(format!(
                "{:?} is a Bluetooth device: opening its microphone drops the speaker to call quality",
                spec.mic
            ));
        }
        let rig = &self.session.rig;
        let order: Vec<String> = if spec.outputs.is_empty() {
            rig.outputs
                .iter()
                .filter(|(_, o)| o.enabled && self.streams.contains_key(&o.device))
                .map(|(n, _)| n.clone())
                .collect()
        } else {
            spec.outputs.clone()
        };
        if let Some(n) = order.iter().find(|n| {
            !rig.outputs
                .get(*n)
                .is_some_and(|o| o.enabled && self.streams.contains_key(&o.device))
        }) {
            return Err(format!("output {n:?} has no running stream"));
        }
        if order.is_empty() {
            return Err("no output to measure".into());
        }
        let mic = MicStream::open(&spec.mic)?;
        let rec = Recording {
            sr: mic.sr,
            ..Default::default()
        };
        let restore_click = self.click.as_ref().map(|c| c.bpm);
        if restore_click != Some(MEASURE_BPM) {
            self.start_click(MEASURE_BPM)?;
        }
        let seconds = if spec.seconds > 0.0 {
            spec.seconds.min(30.0)
        } else {
            4.0
        };
        self.measure = Some(Measure {
            mic,
            rec,
            order: order.clone(),
            k: 0,
            seg_start: now_ns() + PREROLL_NS,
            segments: vec![],
            seconds,
            restore_click,
            dir: spec.dir,
            mic_peak: 0.0,
        });
        self.push_plans();
        let total = order.len() as f64 * (seconds + SETTLE_NS as f64 * 1e-9);
        Ok(json!({"measuring": order, "seconds": total}))
    }

    /// Advance a running measurement: drain the mic, switch output when a
    /// segment is done, analyse after the last.
    fn step_measure(&mut self) {
        let Some(m) = self.measure.as_mut() else {
            return;
        };
        m.mic_peak = m.mic.drain(&mut m.rec);
        if let Some(e) = m.mic.error.lock().ok().and_then(|e| e.clone()) {
            self.stop_click(&format!("microphone error: {e}"));
            self.push_plans();
            return;
        }
        let now = now_ns();
        let end = m.seg_start + SETTLE_NS + (m.seconds * 1e9) as i64;
        if now < end {
            return;
        }
        m.segments.push(Segment {
            output: m.order[m.k].clone(),
            from_ns: m.seg_start + SETTLE_NS,
            to_ns: end,
        });
        m.k += 1;
        m.seg_start = now;
        if m.k < m.order.len() {
            self.push_plans();
            return;
        }
        let mut m = self.measure.take().expect("checked above");
        m.mic.drain(&mut m.rec);
        let (host0, period_ns) = match &self.click {
            Some(c) => (c.anchor.host0_ns, (60e9 / c.bpm).round() as i64),
            None => (0, 1_000_000_000),
        };
        let gaps = mic::analyse(&m.rec, host0, period_ns, &m.segments);
        let mut report = MeasureTelemetry {
            mic: Some(m.mic.name.clone()),
            gaps,
            done_at: Some(unix_ms()),
            dir: m.dir.as_ref().map(|d| d.display().to_string()),
            ..Default::default()
        };
        if let Some(dir) = &m.dir
            && let Err(e) = save_measure(dir, &m, &report)
        {
            report.error = Some(format!("saving the run: {e}"));
        }
        self.last_measure = Some(report);
        drop(m.mic);
        match m.restore_click {
            Some(bpm) if bpm != MEASURE_BPM => {
                let _ = self.start_click(bpm);
            }
            Some(_) => {}
            None => self.click = None,
        }
        self.push_plans();
    }

    fn reconcile_sources(&mut self) {
        let sr = self.session.rig.sample_rate;
        let mut old = std::mem::take(&mut self.sources);
        for spec in &self.session.scene.sources {
            let key = source_key(spec, sr);
            if let Some(i) = old.iter().position(|s| s.key == key) {
                let mut slot = old.swap_remove(i);
                slot.spec = spec.clone();
                self.sources.push(slot);
                continue;
            }
            let state = if let Some(dev) = &spec.input {
                self.live = None; // one input at a time: close the old before opening
                match LiveInput::open(dev, sr) {
                    Ok(input) => {
                        let buf = Buffer::live(input.ring.clone(), "live");
                        self.live = Some(Live::new(input));
                        SourceState::Ready(Arc::new(buf))
                    }
                    Err(e) => SourceState::Failed(e),
                }
            } else if spec.generator.is_some() {
                match source::load(spec, sr) {
                    Ok(b) => SourceState::Ready(Arc::new(b)),
                    Err(e) => SourceState::Failed(e),
                }
            } else {
                let (tx, spec, k) = (self.load_tx.clone(), spec.clone(), key.clone());
                std::thread::spawn(move || {
                    let _ = tx.send((k, source::load(&spec, sr)));
                });
                SourceState::Loading
            };
            self.sources.push(SourceSlot {
                key,
                spec: spec.clone(),
                state,
            });
        }
        if !self
            .sources
            .iter()
            .any(|s| s.spec.input.is_some() && matches!(s.state, SourceState::Ready(_)))
        {
            self.live = None;
        }
    }

    /// Frames per output callback: the rig's choice, else small for a live input.
    fn block(&self) -> usize {
        let live = self.session.scene.sources.iter().any(|s| s.input.is_some());
        self.session
            .rig
            .buffer_frames
            .map_or(if live { LIVE_BLOCK } else { BLOCK }, |b| b as usize)
    }

    /// Open a stream for every device an enabled output uses; close the
    /// rest. `retry` (rescan) also replaces streams whose device was lost.
    fn reconcile_streams(&mut self, retry: bool) {
        if self.kinds.is_empty() {
            self.kinds = devices::list()
                .into_iter()
                .map(|d| (d.name, d.kind))
                .collect();
        }
        let rig = &self.session.rig;
        let needed: Vec<String> = rig
            .outputs
            .values()
            .filter(|o| o.enabled)
            .map(|o| o.device.clone())
            .collect();
        let block = self.block();
        self.streams.retain(|d, s| {
            needed.contains(d)
                && s.block == block
                && !(retry && s.stats.dead.load(Ordering::Relaxed))
        });
        self.device_status.retain(|d, _| needed.contains(d));
        let mut opened = false;
        for dev in needed {
            if self.streams.contains_key(&dev) || (!retry && self.device_status.contains_key(&dev))
            {
                continue;
            }
            match DeviceStream::open_block(&dev, rig.sample_rate, block) {
                Ok(s) => {
                    self.device_status.remove(&dev);
                    self.streams.insert(dev, s);
                    opened = true;
                }
                Err(e) => {
                    let status = if e.contains("not found") {
                        "missing".to_string()
                    } else {
                        e
                    };
                    self.device_status.insert(dev, status);
                }
            }
        }
        // A new stream starts with a transient and its own lead: the live
        // controller measures afresh instead of widening its margin for good.
        if let Some(l) = self.live.as_mut().filter(|_| opened) {
            l.margin_ns = LIVE_MARGIN0_NS;
            l.win_start = now_ns() + 3 * LIVE_SETTLE_NS;
            l.widen_after = l.win_start + LIVE_WARM_NS;
            l.win_min_ns = i64::MAX;
        }
    }

    fn sr(&self) -> f64 {
        self.session.rig.sample_rate as f64
    }

    /// Longest file in frames (generators loop and don't count).
    fn scene_frames(&self) -> Option<i64> {
        self.sources
            .iter()
            .filter_map(|s| match &s.state {
                SourceState::Ready(b) if !b.looped && b.live.is_none() => Some(b.frames as i64),
                _ => None,
            })
            .max()
    }

    /// Update the transport anchor from the document. A new play point or a
    /// play starts `base + PREROLL` from now; a changed alignment or loop
    /// keeps the heard timeline and only re-syncs the callbacks.
    fn reanchor(&mut self, sources_changed: bool) {
        let t = self.session.transport.clone();
        let sr = self.sr();
        let base_ns = (alignment(&self.session.rig).base_ms * 1e6).round() as i64;
        let loop_frames = if t.looping { self.scene_frames() } else { None };
        let mut a = self.anchor;
        let restart = match &self.transport {
            None => true,
            Some(prev) => prev.playing != t.playing || prev.pos_s != t.pos_s,
        };
        if restart {
            if t.playing {
                self.panic = false;
                self.stop_click("stopped: play started");
            }
            a.playing = t.playing;
            a.pos0 = (t.pos_s * sr).round() as i64;
            a.host0_ns = now_ns() + base_ns + PREROLL_NS;
        }
        a.base_ns = base_ns;
        a.loop_frames = loop_frames;
        if let Some(l) = &self.live {
            // Live: the timeline is the capture; play means "on air".
            a.playing = t.playing && l.ready;
            a.pos0 = 0;
            a.host0_ns = l.t0_ns.unwrap_or(0) + l.e_ns + base_ns;
        }
        if restart || a != self.anchor || sources_changed {
            a.epoch = self.next_epoch();
            self.anchor = a;
        }
        self.transport = Some(t);
        if let Some(c) = &self.click
            && c.anchor.base_ns != base_ns
        {
            let epoch = self.next_epoch();
            let c = self.click.as_mut().expect("checked above");
            c.anchor.base_ns = base_ns;
            c.anchor.epoch = epoch;
        }
    }

    /// Ready sources, every group they offer, and the routes in effect.
    fn routing(&self) -> (Vec<Arc<Buffer>>, Vec<ResolvedGroup>, Vec<Feed>) {
        let mut bufs = vec![];
        let mut groups = vec![];
        for s in &self.sources {
            if let SourceState::Ready(b) = &s.state {
                for g in source::groups(b, &s.spec).unwrap_or_default() {
                    groups.push((g.label, bufs.len(), g.ch));
                }
                bufs.push(b.clone());
            }
        }
        let scene = &self.session.scene;
        let placed = |label: &str| scene.objects.contains_key(label);
        let route = |from: &str, to: &str, gain_db| Feed {
            from: from.into(),
            to: to.into(),
            gain_db,
            panned: false,
            pan: None,
        };
        let mut routes: Vec<Feed> = if scene.routes.is_empty() {
            let enabled = self
                .session
                .rig
                .outputs
                .iter()
                .filter(|(_, o)| o.enabled)
                .map(|(n, _)| n);
            // Pair first, then drop the placed: placing one group must not shift the others
            // onto other speakers, or wake a group that had no speaker.
            groups
                .iter()
                .zip(enabled)
                .filter(|(g, _)| !placed(&g.0))
                .map(|(g, o)| route(&g.0, o, 0.0))
                .collect()
        } else {
            scene
                .routes
                .iter()
                .filter(|r| !placed(&r.from))
                .map(|r| route(&r.from, &r.to, r.gain_db))
                .collect()
        };
        let live = self.pan_outputs();
        let spk: Vec<[f64; 2]> = live.iter().map(|x| x.1).collect();
        for (label, ob) in &scene.objects {
            if !groups.iter().any(|g| &g.0 == label) {
                continue;
            }
            let b = pan::blur(ob.spread);
            for ((name, _), g) in live.iter().zip(pan::dbap(ob.pos, &spk, b)) {
                routes.push(Feed {
                    gain_db: (200.0 * g.max(1e-6).log10()).round() / 10.0,
                    panned: true,
                    pan: Some((ob.pos, b)),
                    ..route(label, name, 0.0)
                });
            }
        }
        (bufs, groups, routes)
    }

    /// The outputs placed groups pan over, with their positions: enabled,
    /// with a running stream that has their channels. A speaker that drops
    /// out leaves the panning to the others.
    fn pan_outputs(&self) -> Vec<(String, [f64; 2])> {
        let pos = pan::positions(&self.session.rig);
        self.session
            .rig
            .outputs
            .iter()
            .filter(|(_, o)| {
                o.enabled
                    && self
                        .streams
                        .get(&o.device)
                        .is_some_and(|ds| o.channels.iter().all(|&c| (c as usize) < ds.channels))
            })
            .map(|(n, _)| (n.clone(), pos[n]))
            .collect()
    }

    /// The scene's tap tempo, else the first source's own grid.
    fn grid(&self) -> Option<Grid> {
        if let Some(t) = &self.session.scene.tempo {
            return Some(Grid {
                bpm: t.bpm,
                beat0_s: t.beat0_s,
                from: "scene".into(),
            });
        }
        if let Some(l) = &self.live {
            return l.grid.clone();
        }
        self.sources.iter().find_map(|s| match &s.state {
            SourceState::Ready(b) => b.grid.clone(),
            _ => None,
        })
    }

    fn push_plans(&mut self) {
        let (bufs, groups, routes) = self.routing();
        let sr = self.sr();
        let rig = &self.session.rig;
        let scene = &self.session.scene;
        let align = alignment(rig);
        let any_solo = rig
            .outputs
            .iter()
            .any(|(n, o)| o.enabled && scene.strips.get(n).is_some_and(|s| s.solo));
        let measuring = self.measure.as_ref().and_then(|m| m.order.get(m.k));
        let live: Vec<String> = self.pan_outputs().into_iter().map(|x| x.0).collect();
        let speakers: Vec<[f32; 2]> = {
            let pos = pan::positions(rig);
            live.iter().map(|n| pos[n].map(|x| x as f32)).collect()
        };
        let clock = self.grid().map_or_else(BeatClock::default, |g| BeatClock {
            bpm: g.bpm,
            beat0_s: g.beat0_s,
        });
        // Re-base the spin where it is heard now, so a new speed, tempo or play
        // point turns on from the current angle instead of jumping.
        let rate = if scene.spin != 0.0 {
            clock.bpm / 60.0 / scene.spin / sr
        } else {
            0.0
        };
        if rate != self.spin.rate || self.anchor != self.spin_anchor {
            let now = now_ns();
            let turns = self.spin.at(heard_frames(&self.spin_anchor, sr, now));
            self.spin = SpinPhase {
                p0: heard_frames(&self.anchor, sr, now),
                turns0: turns.rem_euclid(1.0),
                rate,
            };
            self.spin_anchor = self.anchor;
        }
        let spin = self.spin;
        let click = self.click.as_ref();
        for (dev, ds) in self.streams.iter_mut() {
            let mut plan = StreamPlan::silent(sr);
            plan.anchor = click.map_or(self.anchor, |c| c.anchor);
            plan.panic = self.panic;
            plan.clock = clock;
            plan.spin = spin;
            plan.speakers = speakers.clone();
            plan.sources = match click {
                Some(c) => vec![c.buf.clone()],
                None => bufs.clone(),
            };
            let outs: Vec<_> = rig
                .outputs
                .iter()
                .filter(|(_, o)| o.enabled && &o.device == dev)
                .collect();
            ds.slots.retain(|n, _| outs.iter().any(|(m, _)| *m == n));
            for (name, o) in outs {
                if o.channels.iter().any(|&c| c as usize >= ds.channels) {
                    continue; // reported as a status in telemetry
                }
                let reuse = ds
                    .slots
                    .get(name)
                    .filter(|s| s.2 == o.channels)
                    .map(|s| (s.0, s.1));
                let (idx, gen_) = match reuse {
                    Some(x) => x,
                    None => {
                        let used: Vec<usize> = ds
                            .slots
                            .iter()
                            .filter(|(n, _)| *n != name)
                            .map(|(_, s)| s.0)
                            .collect();
                        let Some(idx) = (0..plan.slots.len()).find(|i| !used.contains(i)) else {
                            continue;
                        };
                        ds.next_gen += 1;
                        ds.slots
                            .insert(name.clone(), (idx, ds.next_gen, o.channels.clone()));
                        (idx, ds.next_gen)
                    }
                };
                let mut strip = scene.strips.get(name).cloned().unwrap_or_default();
                let mut audible = !strip.mute && (!any_solo || strip.solo);
                let mut routes_here: Vec<RoutePlan> = routes
                    .iter()
                    .filter(|r| &r.to == name)
                    .filter_map(|r| {
                        let (_, src, ch) = groups.iter().find(|g| g.0 == r.from)?;
                        let pan = match r.pan {
                            Some((p, blur)) => Some(Pan {
                                pos: p.map(|x| x as f32),
                                blur: blur as f32,
                                k: live.iter().position(|n| n == name)?,
                            }),
                            None => None,
                        };
                        Some(RoutePlan {
                            src: *src,
                            ch: [ch[0], *ch.last().unwrap()],
                            nch: ch.len(),
                            gain: if pan.is_some() {
                                1.0
                            } else {
                                db(r.gain_db) as f32
                            },
                            pan,
                        })
                    })
                    .collect();
                if click.is_some() {
                    // The click bypasses the strip's effects and gain (a
                    // low-pass would swallow it); mute and solo still count.
                    routes_here = vec![RoutePlan {
                        src: 0,
                        ch: [0, 0],
                        nch: 1,
                        gain: 1.0,
                        pan: None,
                    }];
                    strip = crate::session::Strip {
                        mute: strip.mute,
                        solo: strip.solo,
                        ..Default::default()
                    };
                }
                if let Some(m) = measuring {
                    audible = m == name;
                }
                let cal_db = o.calibration.as_ref().map_or(0.0, |c| c.level_db);
                plan.slots[idx] = SlotPlan {
                    active: true,
                    gen_,
                    dev_ch: [o.channels[0] as usize, *o.channels.last().unwrap() as usize],
                    nch: o.channels.len(),
                    routes: routes_here,
                    hp: strip.hp_hz.map(|f| Coefs::highpass(f, sr)),
                    lp: strip.lp_hz.map(|f| Coefs::lowpass(f, sr)),
                    reverb: strip.reverb as f32,
                    pre_gain: if audible {
                        db(strip.gain_db) as f32
                    } else {
                        0.0
                    },
                    delay_frames: (align.delay_ms.get(name).copied().unwrap_or(0.0) * 1e-3 * sr)
                        .round() as usize,
                    post_gain: db(cal_db + o.trim_db + scene.master_db) as f32,
                    identify: self.identify.get(name).copied().unwrap_or(0),
                    fx: fx_plan(&strip.fx),
                };
            }
            ds.send(Arc::new(plan));
        }
    }

    fn tick(&mut self) {
        for ds in self.streams.values_mut() {
            ds.flush();
        }
        self.step_measure();
        self.step_live();
        let _ = self.tele_tx.send(self.telemetry());
    }

    /// The live input's latency controller and beat grid (every tick).
    fn step_live(&mut self) {
        let sr = self.sr();
        let now = now_ns();
        // The least headroom any output callback saw since the last tick.
        let h = self
            .streams
            .values()
            .map(|ds| ds.stats.headroom.swap(i64::MAX, Ordering::Relaxed))
            .min()
            .unwrap_or(i64::MAX);
        let Some(l) = self.live.as_mut() else {
            return;
        };
        if let Some(t) = l.input.frame0_ns(sr) {
            l.t_latest = Some(t);
        }
        if now >= l.next_mute_check {
            l.next_mute_check = now + 1_000_000_000;
            l.muted = devices::muted(&l.input.name);
        }
        let mut retune = l.t0_ns.is_none() && l.t_latest.is_some();
        if l.t0_ns.is_some() && now >= l.win_start && h != i64::MAX {
            let h_ns = (h as f64 * 1e9 / sr) as i64;
            l.win_min_ns = l.win_min_ns.min(h_ns);
            if !l.ready {
                if now - l.win_start >= LIVE_WARM_NS {
                    l.e_ns -= l.win_min_ns - l.margin_ns;
                    l.ready = true;
                    retune = true;
                }
            } else if h_ns < 0 {
                if now >= l.widen_after {
                    l.underruns += 1;
                    l.margin_ns = (l.margin_ns + LIVE_MARGIN_STEP_NS).min(LIVE_MARGIN_MAX_NS);
                }
                l.e_ns += l.margin_ns - h_ns;
                retune = true;
            } else if now - l.win_start >= LIVE_WINDOW_NS {
                if l.win_min_ns > l.margin_ns + LIVE_SLACK_NS {
                    l.e_ns -= l.win_min_ns - l.margin_ns;
                    retune = true;
                } else {
                    l.win_start = now;
                    l.win_min_ns = i64::MAX;
                }
            }
        }
        let mut grid_changed = false;
        if l.ready && now >= l.next_detect {
            l.next_detect = now + LIVE_DETECT_EVERY_NS;
            let ring = &l.input.ring;
            let (start, data) = ring.recent((LIVE_DETECT_S * sr) as usize);
            if data.len() >= ring.channels * (6.0 * sr) as usize
                && let Some((bpm, ph)) = crate::beat::detect(&data, ring.channels, sr, None)
            {
                let new = Grid {
                    bpm,
                    beat0_s: start as f64 / sr + ph,
                    from: "live".into(),
                };
                // Keep a grid that still lands on the beat: every swap nudges the effects.
                let keep = l.grid.as_ref().is_some_and(|g| {
                    let beats = (new.beat0_s - g.beat0_s) * g.bpm / 60.0;
                    (g.bpm - bpm).abs() < 0.5 && (beats - beats.round()).abs() * 60e3 / g.bpm < 25.0
                });
                if !keep {
                    l.grid = Some(new);
                    grid_changed = true;
                }
            }
        }
        if retune {
            // A newer frame-0 estimate moves the anchor's reference, not the
            // audio: `e` absorbs the move, so the correction above still holds.
            if let (Some(new), Some(old)) = (l.t_latest, l.t0_ns) {
                l.e_ns -= new - old;
            }
            l.e_ns = l.e_ns.clamp(-LIVE_E_MAX_NS, LIVE_E_MAX_NS);
            l.t0_ns = l.t_latest;
            l.win_start = now + LIVE_SETTLE_NS;
            l.win_min_ns = i64::MAX;
            self.reanchor(false);
        }
        if retune || grid_changed {
            self.push_plans();
        }
    }

    fn telemetry(&self) -> Telemetry {
        let sr = self.sr();
        let a = &self.anchor;
        let mut pos = heard_frames(a, sr, now_ns());
        let spin_turns = self.spin.at(pos).rem_euclid(1.0);
        let spin_rate = if a.playing { self.spin.rate * sr } else { 0.0 };
        if let Some(l) = a.loop_frames.filter(|&l| l > 0) {
            pos %= l as f64;
        }
        let align = alignment(&self.session.rig);
        let positions = pan::positions(&self.session.rig);
        let mut outputs = IndexMap::new();
        for (name, o) in &self.session.rig.outputs {
            let mut t = OutputTelemetry {
                kind: self.kinds.get(&o.device).cloned(),
                ..Default::default()
            };
            match self.streams.get(&o.device) {
                _ if !o.enabled => t.status = "disabled".into(),
                None => {
                    t.status = self
                        .device_status
                        .get(&o.device)
                        .cloned()
                        .unwrap_or_else(|| "missing".into())
                }
                Some(ds) => {
                    t.status = if ds.stats.dead.load(Ordering::Relaxed) {
                        "lost (rescan to reopen)".into()
                    } else if let Some(c) = o.channels.iter().find(|&&c| c as usize >= ds.channels)
                    {
                        format!("channel {c} out of range: the device has {}", ds.channels)
                    } else if let Some(e) = ds.stats.error.lock().ok().and_then(|e| e.clone()) {
                        format!("ok (last error: {e})")
                    } else {
                        "ok".into()
                    };
                    if let Some((slot, _, _)) = ds.slots.get(name) {
                        let p =
                            f32::from_bits(ds.stats.peaks[*slot].swap(0, Ordering::Relaxed)) as f64;
                        t.peak_db = Some((20.0 * p.max(1e-9).log10() * 10.0).round() / 10.0);
                    }
                    t.underruns = ds.fit.underruns;
                    t.slips = ds.stats.slips.load(Ordering::Relaxed);
                    if let Some((ppm, res)) = ds.fit.estimate(ds.sr as f64) {
                        t.clock_ppm = Some((ppm * 100.0).round() / 100.0);
                        t.clock_residual_ms = Some((res * 1000.0).round() / 1000.0);
                    }
                    t.stream_epoch = Some(ds.epoch);
                    t.stale = o
                        .calibration
                        .as_ref()
                        .and_then(|c| c.stream_epoch)
                        .is_some_and(|e| e != ds.epoch);
                }
            }
            t.delay_ms = align.delay_ms.get(name).copied();
            t.pos = positions[name];
            t.lead_ms = self
                .streams
                .get(&o.device)
                .map(|ds| ds.stats.lead_ns.load(Ordering::Relaxed) as f64 * 1e-6)
                .filter(|&l| l > 0.0)
                .map(|l| (l * 10.0).round() / 10.0);
            outputs.insert(name.clone(), t);
        }
        let sources = self
            .sources
            .iter()
            .map(|s| match &s.state {
                SourceState::Loading => SourceTelemetry {
                    status: "loading".into(),
                    channels: 0,
                    duration_s: None,
                    groups: vec![],
                },
                SourceState::Failed(e) => SourceTelemetry {
                    status: format!("error: {e}"),
                    channels: 0,
                    duration_s: None,
                    groups: vec![],
                },
                SourceState::Ready(b) => {
                    let (status, groups) = match source::groups(b, &s.spec) {
                        Ok(g) => ("ready".to_string(), g),
                        Err(e) => (format!("error: {e}"), vec![]),
                    };
                    SourceTelemetry {
                        status,
                        channels: b.channels,
                        duration_s: (!b.looped).then(|| b.frames as f64 / sr),
                        groups,
                    }
                }
            })
            .collect();
        Telemetry {
            pos_heard_s: pos / sr,
            playing: a.playing,
            panic: self.panic,
            base_ms: align.base_ms,
            duration_s: self.scene_frames().map(|f| f as f64 / sr),
            outputs,
            sources,
            routes: self.routing().2,
            grid: self.grid(),
            spin_turns,
            spin_rate,
            mic: self
                .measure
                .as_ref()
                .map(|m| (20.0 * (m.mic_peak.max(1e-9) as f64).log10() * 10.0).round() / 10.0),
            click_bpm: self.click.as_ref().map(|c| c.bpm),
            live: self.live.as_ref().map(|l| {
                let lead = self
                    .streams
                    .values()
                    .map(|ds| ds.stats.lead_ns.load(Ordering::Relaxed))
                    .max()
                    .unwrap_or(0);
                let ms = |ns: i64| (ns as f64 * 1e-5).round() / 10.0;
                let err = l.input.error.lock().ok().and_then(|e| e.clone());
                LiveTelemetry {
                    input: l.input.name.clone(),
                    status: match (err, l.t0_ns, l.ready) {
                        (Some(e), _, _) => format!("error: {e} (rescan to reopen)"),
                        _ if l.muted => format!(
                            "{} is muted in macOS: unmute it in Audio MIDI Setup, or only silence comes in",
                            l.input.name
                        ),
                        (None, None, _) => "waiting for audio".into(),
                        (None, Some(_), false) => "tuning".into(),
                        (None, Some(_), true) => "on air".into(),
                    },
                    latency_ms: ms(l.e_ns) + align.base_ms,
                    engine_ms: ms(l.e_ns - lead),
                    margin_ms: ms(l.margin_ns),
                    underruns: l.underruns,
                }
            }),
            measure: match &self.measure {
                Some(m) => {
                    let per = m.seconds + SETTLE_NS as f64 * 1e-9;
                    let done =
                        m.k as f64 * per + ((now_ns() - m.seg_start) as f64 * 1e-9).clamp(0.0, per);
                    Some(MeasureTelemetry {
                        running: true,
                        progress: (done / (per * m.order.len() as f64)).min(1.0),
                        output: m.order.get(m.k).cloned(),
                        mic: Some(m.mic.name.clone()),
                        ..Default::default()
                    })
                }
                None => self.last_measure.clone(),
            },
        }
    }
}

/// The callback's form of a strip's effects (only those switched on).
fn fx_plan(fx: &Fx) -> FxPlan {
    let gate = &fx.gate;
    let mut steps = [false; crate::session::MAX_PATTERN];
    for (s, c) in steps.iter_mut().zip(gate.pattern.chars()) {
        *s = c == 'x' || c == 'X';
    }
    FxPlan {
        tremolo: fx.tremolo.on.then_some(TremoloPlan {
            beats: fx.tremolo.beats,
            depth: fx.tremolo.depth as f32,
            phase: fx.tremolo.phase_deg / 360.0,
        }),
        gate: gate.on.then_some(GatePlan {
            steps,
            len: gate.pattern.chars().count().max(1),
            step_beats: gate.step_beats,
        }),
        sweep: fx.sweep.on.then_some(SweepPlan {
            beats: fx.sweep.beats,
            low_hz: fx.sweep.low_hz,
            high_hz: fx.sweep.high_hz,
            resonance: fx.sweep.resonance as f32,
            phase: fx.sweep.phase_deg / 360.0,
        }),
    }
}

/// `mic.wav`, `result.json` and a `context.md` (parent rule 6) in `dir`.
fn save_measure(dir: &std::path::Path, m: &Measure, r: &MeasureTelemetry) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    m.rec.write_wav(&dir.join("mic.wav"))?;
    let result = json!({
        "mic": r.mic, "mic_sr": m.rec.sr, "click_bpm": MEASURE_BPM,
        "seconds_per_output": m.seconds, "order": m.order, "gaps": r.gaps,
    });
    std::fs::write(
        dir.join("result.json"),
        serde_json::to_string_pretty(&result).unwrap_or_default() + "\n",
    )?;
    let rows: String = r
        .gaps
        .iter()
        .map(|g| {
            format!(
                "| {} | {:+.1} | {:+.1} | {:.1} | {}\n",
                g.output,
                g.gap_ms,
                g.residual_ms,
                g.snr_db,
                if g.ok { "ok" } else { "weak" }
            )
        })
        .collect();
    let ctx = format!(
        "# Measure gap\n\nWhy: check that the speakers sound together. A {MEASURE_BPM} bpm click train played on one output at a time ({:.0} s each, after {:.1} s to settle), recorded by `{}`; each stretch folded at the click period, phase-locked to the engine's transport. `mic.wav` is the raw recording (float, mono).\n\n| output | gap ms (vs first) | residual ms | snr dB | quality\n|---|---|---|---|---\n{rows}\nGap: + = heard later than the first output. Residual: heard after the time the engine expects, about +1 ms of it the onset detector.\n",
        m.seconds,
        SETTLE_NS as f64 * 1e-9,
        m.mic.name,
    );
    std::fs::write(dir.join("context.md"), ctx)
}
