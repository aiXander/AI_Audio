//! The engine thread and its handle: the surface the server (and later
//! WZRD) talks to. Whole document in ([`Engine::apply`]), commands
//! ([`Engine::command`]), telemetry out (the receiver from
//! [`Engine::start`], about 20 Hz). The thread owns the device streams, the
//! decoded sources and the transport anchor, and converges the streams on
//! each new document.

use crate::clock::now_ns;
use crate::devices;
use crate::dsp::{Coefs, db};
use crate::session::{Route, Session, SourceSpec, Transport, alignment};
use crate::source::{self, Buffer, GroupInfo};
use crate::stream::{Anchor, DeviceStream, RoutePlan, SlotPlan, StreamPlan};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(50);
/// Play starts this long after the compensation delay has been filled.
const PREROLL_NS: i64 = 150_000_000;

#[derive(Debug, Clone)]
pub enum Command {
    /// Mute every output within one block (post-delay), until the next play.
    Panic,
    /// Re-enumerate devices; reopen missing or lost streams.
    Rescan,
    /// A one-second noise burst on this output only.
    Identify(String),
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
    /// Peak since the last report, dBFS (keep-alive alone reads ≈ −72).
    pub peak_db: Option<f64>,
    pub underruns: u64,
    pub slips: u64,
    pub clock_ppm: Option<f64>,
    pub clock_residual_ms: Option<f64>,
    pub delay_ms: Option<f64>,
    pub stream_epoch: Option<u64>,
    /// The calibration was taken on an older stream.
    pub stale: bool,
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
    /// The routes in effect (the scene's, or the automatic pairing).
    pub routes: Vec<Route>,
    /// Calibration microphone level (phase 2).
    pub mic: Option<f64>,
}

pub struct Engine {
    tx: Sender<Msg>,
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
    state: SourceState,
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
    panic: bool,
    identify: HashMap<String, u64>,
    tele_tx: Sender<Telemetry>,
}

fn source_key(spec: &SourceSpec, sr: u32) -> String {
    format!("{sr}:{}", serde_json::to_string(spec).unwrap_or_default())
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
            transport: None,
            panic: false,
            identify: HashMap::new(),
            tele_tx,
        }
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
            Command::Rescan => {
                let list = devices::list();
                self.kinds = list
                    .iter()
                    .map(|d| (d.name.clone(), d.kind.clone()))
                    .collect();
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
                self.push_plans();
                Ok(json!({"identify": true}))
            }
        }
    }

    fn reconcile_sources(&mut self) {
        let sr = self.session.rig.sample_rate;
        let mut old = std::mem::take(&mut self.sources);
        for spec in &self.session.scene.sources {
            let key = source_key(spec, sr);
            if let Some(i) = old.iter().position(|s| s.key == key) {
                self.sources.push(old.swap_remove(i));
                continue;
            }
            let state = if spec.generator.is_some() {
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
            self.sources.push(SourceSlot { key, state });
        }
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
        self.streams
            .retain(|d, s| needed.contains(d) && !(retry && s.stats.dead.load(Ordering::Relaxed)));
        self.device_status.retain(|d, _| needed.contains(d));
        for dev in needed {
            if self.streams.contains_key(&dev) || (!retry && self.device_status.contains_key(&dev))
            {
                continue;
            }
            match DeviceStream::open(&dev, rig.sample_rate) {
                Ok(s) => {
                    self.device_status.remove(&dev);
                    self.streams.insert(dev, s);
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
    }

    fn sr(&self) -> f64 {
        self.session.rig.sample_rate as f64
    }

    /// Longest file in frames (generators loop and don't count).
    fn scene_frames(&self) -> Option<i64> {
        self.sources
            .iter()
            .filter_map(|s| match &s.state {
                SourceState::Ready(b) if !b.looped => Some(b.frames as i64),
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
            }
            a.playing = t.playing;
            a.pos0 = (t.pos_s * sr).round() as i64;
            a.host0_ns = now_ns() + base_ns + PREROLL_NS;
        }
        a.base_ns = base_ns;
        a.loop_frames = loop_frames;
        if restart || a != self.anchor || sources_changed {
            a.epoch = self.anchor.epoch + 1;
            self.anchor = a;
        }
        self.transport = Some(t);
    }

    /// Ready sources, every group they offer, and the routes in effect.
    fn routing(&self) -> (Vec<Arc<Buffer>>, Vec<ResolvedGroup>, Vec<Route>) {
        let mut bufs = vec![];
        let mut groups = vec![];
        for s in &self.sources {
            if let SourceState::Ready(b) = &s.state {
                for g in &b.groups {
                    groups.push((g.label.clone(), bufs.len(), g.ch.clone()));
                }
                bufs.push(b.clone());
            }
        }
        let scene = &self.session.scene;
        let routes = if scene.routes.is_empty() {
            let enabled = self
                .session
                .rig
                .outputs
                .iter()
                .filter(|(_, o)| o.enabled)
                .map(|(n, _)| n);
            groups
                .iter()
                .zip(enabled)
                .map(|(g, o)| Route {
                    from: g.0.clone(),
                    to: o.clone(),
                    gain_db: 0.0,
                })
                .collect()
        } else {
            scene.routes.clone()
        };
        (bufs, groups, routes)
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
        for (dev, ds) in self.streams.iter_mut() {
            let mut plan = StreamPlan::silent(sr);
            plan.anchor = self.anchor;
            plan.panic = self.panic;
            plan.sources = bufs.clone();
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
                let strip = scene.strips.get(name).cloned().unwrap_or_default();
                let audible = !strip.mute && (!any_solo || strip.solo);
                let cal_db = o.calibration.as_ref().map_or(0.0, |c| c.level_db);
                plan.slots[idx] = SlotPlan {
                    active: true,
                    gen_,
                    dev_ch: [o.channels[0] as usize, *o.channels.last().unwrap() as usize],
                    nch: o.channels.len(),
                    routes: routes
                        .iter()
                        .filter(|r| &r.to == name)
                        .filter_map(|r| {
                            let (_, src, ch) = groups.iter().find(|g| g.0 == r.from)?;
                            Some(RoutePlan {
                                src: *src,
                                ch: [ch[0], *ch.last().unwrap()],
                                nch: ch.len(),
                                gain: db(r.gain_db) as f32,
                            })
                        })
                        .collect(),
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
                };
            }
            ds.send(Arc::new(plan));
        }
    }

    fn tick(&mut self) {
        for ds in self.streams.values_mut() {
            ds.flush();
        }
        let _ = self.tele_tx.send(self.telemetry());
    }

    fn telemetry(&self) -> Telemetry {
        let sr = self.sr();
        let a = &self.anchor;
        let mut pos = if a.playing {
            (a.pos0 as f64 + (now_ns() - a.host0_ns) as f64 * sr * 1e-9).max(a.pos0 as f64)
        } else {
            a.pos0 as f64
        };
        if let Some(l) = a.loop_frames.filter(|&l| l > 0) {
            pos %= l as f64;
        }
        let align = alignment(&self.session.rig);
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
                SourceState::Ready(b) => SourceTelemetry {
                    status: "ready".into(),
                    channels: b.channels,
                    duration_s: (!b.looped).then(|| b.frames as f64 / sr),
                    groups: b.groups.clone(),
                },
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
            mic: None,
        }
    }
}
