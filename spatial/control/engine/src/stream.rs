//! One `cpal` output stream per device, and its realtime callback.
//!
//! The engine thread builds an immutable [`StreamPlan`] (sources, anchor,
//! per-output strip, delay and gains) and hands it over a lock-free ring;
//! the callback swaps it in at the top of a buffer and hands the old one
//! back, so it is freed on the engine thread. The callback never allocates,
//! locks or logs.
//!
//! Per output, in order (spec 04 *Engine rules*): routed groups summed
//! (placed groups panned, turning with the spin) → high-pass, low-pass →
//! sweep → tremolo × gate → reverb → strip gain and mute → delay line `D`
//! → identify burst → correction and master gain (`panic` zeroes it) →
//! −1 dBFS limiter → keep-alive (a 10 Hz tone at −60 dBFS) → device channels.
//!
//! Everything before the delay reads the beat position of the source frame
//! it is rendering, so the effects and the spin land on the beat at the
//! listener on every speaker alike.

use crate::dsp::{Biquad, Coefs, Freeverb, Limiter, Rng};
use crate::session::{MAX_DELAY_MS, MAX_OUTPUTS_PER_DEVICE, MAX_PATTERN};
use crate::source::Buffer;
use cpal::traits::{DeviceTrait, StreamTrait};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};

/// Frames per callback asked of every device for files (Bluetooth already
/// costs 150–350 ms and files play ahead, so a big block is free and absorbs
/// jitter); also the most one render pass handles.
pub const BLOCK: usize = 2048;
/// The same with a live input, where every frame of output buffer is
/// latency (BlackHole round trip measured 12.2 ms at 256, 7.8 at 128, 6.2 at
/// 64). 256 keeps twice the deadline slack of 128 for a busy Mac; the 4 ms
/// it costs is under the ±5 ms sync bar. A wired DJ rig can ask for 128.
pub const LIVE_BLOCK: usize = 256;
/// Routes one output can sum.
pub const MAX_ROUTES: usize = 16;
const SLIP_MS: f64 = 2.0;
const XFADE_MS: f64 = 10.0;
/// Every output always carries this, so a Bluetooth speaker never sees digital silence (it
/// could gate its amplifier). A tone below hearing and below every speaker's own high-pass,
/// not noise: −72 dBFS white noise was a clearly audible hiss on a muted or paused speaker
/// turned up. SBC keeps it (no hearing model); the meters read −60 dB as empty.
const KEEP_ALIVE: f32 = 1e-3; // −60 dBFS
const KEEP_ALIVE_HZ: f64 = 10.0;
const IDENTIFY_LEVEL: f32 = 0.125; // −18 dBFS

/// The transport as the callbacks see it. Heard position at host time `t`
/// is `pos0 + (t − host0)·sr`; a block whose first frame plays at `T` is
/// rendered from position `pos0 + (T + base − host0)·sr` (the write
/// position), so after each output's delay `D` all outputs sound together.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Anchor {
    /// Bumped on every transport or alignment change: the callbacks re-sync
    /// to it (with a crossfade) without counting a slip.
    pub epoch: u64,
    pub playing: bool,
    pub host0_ns: i64,
    pub pos0: i64,
    pub base_ns: i64,
    /// Transport loop length in frames (the longest file), when looping.
    pub loop_frames: Option<i64>,
}

impl Anchor {
    /// Scene position → position inside the sources, `None` = silence
    /// (before the play point, the pre-roll).
    #[inline]
    fn map(&self, p: i64) -> Option<i64> {
        if p < self.pos0 {
            return None;
        }
        Some(match self.loop_frames {
            Some(l) if l > 0 => p % l,
            _ => p,
        })
    }
}

/// Beats at a source frame: `(frame / sr − beat0_s) · bpm / 60`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BeatClock {
    pub bpm: f64,
    pub beat0_s: f64,
}

impl Default for BeatClock {
    fn default() -> Self {
        BeatClock {
            bpm: 120.0,
            beat0_s: 0.0,
        }
    }
}

impl BeatClock {
    #[inline]
    pub fn beat_at(&self, frame: i64, sr: f64) -> f64 {
        (frame as f64 / sr - self.beat0_s) * self.bpm / 60.0
    }
}

/// How far the spin has turned the room, as a line in the scene position:
/// `turns0` at frame `p0`, `rate` turns per frame. The engine re-bases it on
/// every speed, tempo or transport change so the angle never jumps; the rate
/// follows the tempo, the angle carries on from wherever it is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpinPhase {
    pub p0: f64,
    pub turns0: f64,
    pub rate: f64,
}

impl SpinPhase {
    #[inline]
    pub fn at(&self, p: f64) -> f64 {
        self.turns0 + (p - self.p0) * self.rate
    }
}

/// A placed group: panned over the plan's `speakers` by distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pan {
    pub pos: [f32; 2],
    pub blur: f32,
    /// This output's index in `StreamPlan::speakers`.
    pub k: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoutePlan {
    pub src: usize,
    pub ch: [usize; 2],
    /// 1 = mono group, 2 = stereo.
    pub nch: usize,
    pub gain: f32,
    pub pan: Option<Pan>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TremoloPlan {
    pub beats: f64,
    pub depth: f32,
    /// In turns (0–1).
    pub phase: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GatePlan {
    pub steps: [bool; MAX_PATTERN],
    pub len: usize,
    pub step_beats: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SweepPlan {
    pub beats: f64,
    pub low_hz: f64,
    pub high_hz: f64,
    pub resonance: f32,
    /// In turns (0–1).
    pub phase: f64,
}

/// The strip's tempo-synced effects; `None` = off.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FxPlan {
    pub tremolo: Option<TremoloPlan>,
    pub gate: Option<GatePlan>,
    pub sweep: Option<SweepPlan>,
}

impl TremoloPlan {
    /// Level at `beat`: swells once per `beats`, full at phase 0.
    #[inline]
    pub fn gain(&self, beat: f64) -> f32 {
        let c = (std::f64::consts::TAU * (beat / self.beats - self.phase)).cos() as f32;
        1.0 - self.depth + self.depth * (0.5 + 0.5 * c)
    }
}

impl GatePlan {
    /// Open or shut at `beat` (before the 4 ms smoothing).
    #[inline]
    pub fn open(&self, beat: f64) -> bool {
        let step = (beat / self.step_beats).floor() as i64;
        self.steps[step.rem_euclid(self.len as i64) as usize]
    }
}

impl SweepPlan {
    /// Cutoff at `beat`: low → high → low once per `beats`, log scale.
    #[inline]
    pub fn cutoff(&self, beat: f64) -> f64 {
        let c = (std::f64::consts::TAU * (beat / self.beats - self.phase)).cos();
        self.low_hz * (self.high_hz / self.low_hz).powf(0.5 - 0.5 * c)
    }
}

#[derive(Clone, Debug, Default)]
pub struct SlotPlan {
    pub active: bool,
    /// A new generation resets the slot's DSP state (a new output took it).
    pub gen_: u64,
    pub dev_ch: [usize; 2],
    pub nch: usize,
    pub routes: Vec<RoutePlan>,
    pub hp: Option<Coefs>,
    pub lp: Option<Coefs>,
    pub reverb: f32,
    pub pre_gain: f32,
    pub delay_frames: usize,
    pub post_gain: f32,
    /// A new value starts a one-second identify burst.
    pub identify: u64,
    pub fx: FxPlan,
}

pub struct StreamPlan {
    pub sr: f64,
    pub anchor: Anchor,
    pub panic: bool,
    pub sources: Vec<Arc<Buffer>>,
    pub slots: Vec<SlotPlan>,
    pub clock: BeatClock,
    /// The turn of every placed group around the listener.
    pub spin: SpinPhase,
    /// Positions of every output that placed groups pan over (all devices).
    pub speakers: Vec<[f32; 2]>,
}

impl StreamPlan {
    pub fn silent(sr: f64) -> StreamPlan {
        StreamPlan {
            sr,
            anchor: Anchor::default(),
            panic: false,
            sources: vec![],
            slots: vec![SlotPlan::default(); MAX_OUTPUTS_PER_DEVICE],
            clock: BeatClock::default(),
            spin: SpinPhase::default(),
            speakers: vec![],
        }
    }
}

/// Counters the callback writes and the engine thread reads.
pub struct StreamStats {
    pub slips: AtomicU64,
    /// Per slot: f32 bits of the largest |sample| since the last read.
    pub peaks: [AtomicU32; MAX_OUTPUTS_PER_DEVICE],
    pub dead: AtomicBool,
    pub error: Mutex<Option<String>>,
    /// Live input: the least (captured − needed) frames a callback saw since
    /// the last read; `i64::MAX` = none. Below 0 = it read past the capture.
    pub headroom: AtomicI64,
    /// How far ahead of its callback a block plays (buffer + the latency and
    /// safety offset macOS reports), ns.
    pub lead_ns: AtomicI64,
}

struct Slot {
    gen_: u64,
    hp: [Biquad; 2],
    lp: [Biquad; 2],
    verb: [Freeverb; 2],
    delay: Vec<f32>,
    w: usize,
    cur_delay: usize,
    pre: f32,
    post: f32,
    route_cur: [f32; MAX_ROUTES],
    route_key: [(usize, usize, usize); MAX_ROUTES],
    lim: Limiter,
    identify: u64,
    identify_left: usize,
    rng: Rng,
    /// Keep-alive tone's phase, in cycles.
    ka_phase: f64,
    /// Smoothed gate level and its per-sample coefficient (4 ms).
    gate: f32,
    gate_k: f32,
    /// Sweep's state-variable filter, per channel.
    svf: [[f32; 2]; 2],
}

impl Slot {
    fn new(sr: f64, seed: u32) -> Slot {
        let cap = (MAX_DELAY_MS * 1e-3 * sr) as usize + BLOCK + 1;
        Slot {
            gen_: 0,
            hp: [Biquad::default(); 2],
            lp: [Biquad::default(); 2],
            verb: [Freeverb::new(sr, 0), Freeverb::new(sr, 23)],
            delay: vec![0.0; cap * 2],
            w: 0,
            cur_delay: 0,
            pre: 0.0,
            post: 0.0,
            route_cur: [0.0; MAX_ROUTES],
            route_key: [(usize::MAX, 0, 0); MAX_ROUTES],
            lim: Limiter::new(sr),
            identify: 0,
            identify_left: 0,
            rng: Rng::new(seed),
            ka_phase: 0.0,
            gate: 1.0,
            gate_k: (1.0 - (-1.0 / (0.004 * sr)).exp()) as f32,
            svf: [[0.0; 2]; 2],
        }
    }

    fn reset(&mut self, p: &SlotPlan) {
        self.gen_ = p.gen_;
        self.hp = [Biquad::default(); 2];
        self.lp = [Biquad::default(); 2];
        self.verb.iter_mut().for_each(Freeverb::clear);
        self.delay.fill(0.0);
        self.cur_delay = p.delay_frames;
        self.pre = 0.0;
        self.post = 0.0;
        self.route_cur = [0.0; MAX_ROUTES];
        self.route_key = [(usize::MAX, 0, 0); MAX_ROUTES];
        self.identify = p.identify;
        self.identify_left = 0;
        self.gate = 1.0;
        self.svf = [[0.0; 2]; 2];
    }
}

struct Callback {
    plan: Arc<StreamPlan>,
    rx: rtrb::Consumer<Arc<StreamPlan>>,
    ret: rtrb::Producer<Arc<StreamPlan>>,
    ts: rtrb::Producer<(i64, u32)>,
    stats: Arc<StreamStats>,
    slots: Vec<Slot>,
    dev_channels: usize,
    /// Read head: the write position of the next frame.
    rh: i64,
    epoch: u64,
    was_playing: bool,
    /// Crossfade from the old read head after a re-sync.
    xf_from: i64,
    xf_left: usize,
    xf_len: usize,
    xf_old_playing: bool,
    new_buf: Vec<f32>,
    old_buf: Vec<f32>,
}

/// Sum the routes of one output at positions `pos..pos+n` into `out`
/// (interleaved stereo), gains ramping linearly from `cur` to `to`.
#[allow(clippy::too_many_arguments)]
fn render(
    plan: &StreamPlan,
    sp: &SlotPlan,
    cur: &[f32; MAX_ROUTES],
    to: &[f32; MAX_ROUTES],
    pos: i64,
    n: usize,
    playing: bool,
    out: &mut [f32],
) {
    out[..2 * n].fill(0.0);
    if !playing {
        return;
    }
    let a = &plan.anchor;
    for (k, r) in sp.routes.iter().enumerate().take(MAX_ROUTES) {
        let src = &plan.sources[r.src];
        let (g0, g1) = (cur[k], to[k]);
        for i in 0..n {
            let Some(f) = a.map(pos + i as i64).and_then(|p| src.frame_at(p)) else {
                continue;
            };
            let g = g0 + (g1 - g0) * i as f32 / n as f32;
            let x0 = src.sample(f, r.ch[0]);
            let x1 = if r.nch == 2 {
                src.sample(f, r.ch[1])
            } else {
                x0
            };
            if sp.nch == 2 {
                out[2 * i] += x0 * g;
                out[2 * i + 1] += x1 * g;
            } else {
                out[2 * i] += 0.5 * (x0 + x1) * g;
            }
        }
    }
}

impl Callback {
    fn on_data(&mut self, data: &mut [f32], info: &cpal::OutputCallbackInfo) {
        while let Ok(p) = self.rx.pop() {
            let old = std::mem::replace(&mut self.plan, p);
            if let Err(rtrb::PushError::Full(old)) = self.ret.push(old) {
                std::mem::forget(old); // never frees here; the ring is sized so this can't happen
            }
        }
        data.fill(0.0);
        let ch = self.dev_channels;
        let frames = data.len() / ch;
        let ts = info.timestamp();
        let _ = self.ts.push((ts.callback.as_nanos() as i64, frames as u32));
        self.stats.lead_ns.store(
            ts.playback.as_nanos() as i64 - ts.callback.as_nanos() as i64,
            Ordering::Relaxed,
        );
        let plan = self.plan.clone();
        let a = plan.anchor;
        let sr = plan.sr;

        // Where the master clock wants this block to start, vs where we are.
        let expected = a.pos0
            + ((ts.playback.as_nanos() as i64 + a.base_ns - a.host0_ns) as f64 * sr * 1e-9).round()
                as i64;
        let xf = (XFADE_MS * 1e-3 * sr) as usize;
        if a.epoch != self.epoch {
            self.start_xfade(xf);
            self.rh = expected;
            self.epoch = a.epoch;
        } else if a.playing && (self.rh - expected).abs() as f64 > SLIP_MS * 1e-3 * sr {
            self.stats.slips.fetch_add(1, Ordering::Relaxed);
            self.start_xfade(xf);
            self.rh = expected;
        }
        // Live: how far the capture is ahead of this block's last frame
        // (none while the block lies before the input opened).
        if let Some(need) = a.map(self.rh + frames as i64) {
            for r in plan.sources.iter().filter_map(|s| s.live.as_ref()) {
                self.stats
                    .headroom
                    .fetch_min(r.written() - need, Ordering::Relaxed);
            }
        }

        let mut off = 0;
        while off < frames {
            let n = BLOCK.min(frames - off);
            for (si, sp) in plan.slots.iter().enumerate() {
                if sp.active {
                    self.process_slot(&plan, si, sp, off, n, data);
                }
            }
            self.rh += n as i64;
            if self.xf_left > 0 {
                self.xf_from += n as i64;
                self.xf_left = self.xf_left.saturating_sub(n);
            }
            off += n;
        }
        self.was_playing = a.playing;
    }

    fn start_xfade(&mut self, len: usize) {
        self.xf_from = self.rh;
        self.xf_old_playing = self.was_playing;
        self.xf_left = len;
        self.xf_len = len.max(1);
    }

    fn process_slot(
        &mut self,
        plan: &StreamPlan,
        si: usize,
        sp: &SlotPlan,
        off: usize,
        n: usize,
        data: &mut [f32],
    ) {
        let slot = &mut self.slots[si];
        if slot.gen_ != sp.gen_ {
            slot.reset(sp);
        }
        let playing = plan.anchor.playing;
        let sr = plan.sr;
        // The beat of this block's first frame (the source frame rendered).
        let beat0 = plan.anchor.map(self.rh).map(|p| plan.clock.beat_at(p, sr));
        // The spin at this block's first frame (scene position: no jump at a loop).
        let turns = plan.spin.at(self.rh as f64);
        let mut to = [0f32; MAX_ROUTES];
        for (k, r) in sp.routes.iter().enumerate().take(MAX_ROUTES) {
            to[k] = r.gain
                * r.pan.map_or(1.0, |p| {
                    let pos = crate::pan::rotate(p.pos, turns);
                    crate::pan::dbap_one(pos, &plan.speakers, p.k, p.blur)
                });
            let key = (r.src, r.ch[0], r.ch[1]);
            if slot.route_key[k] != key {
                slot.route_key[k] = key;
                slot.route_cur[k] = to[k];
            }
        }
        render(
            plan,
            sp,
            &slot.route_cur,
            &to,
            self.rh,
            n,
            playing,
            &mut self.new_buf,
        );
        if self.xf_left > 0 {
            render(
                plan,
                sp,
                &slot.route_cur,
                &to,
                self.xf_from,
                n,
                self.xf_old_playing,
                &mut self.old_buf,
            );
            let done = self.xf_len - self.xf_left;
            for i in 0..n.min(self.xf_left) {
                let t = (done + i) as f32 / self.xf_len as f32;
                for j in 2 * i..2 * i + 2 {
                    self.new_buf[j] = self.old_buf[j] * (1.0 - t) + self.new_buf[j] * t;
                }
            }
        }
        slot.route_cur = to;
        if sp.identify != slot.identify {
            slot.identify = sp.identify;
            slot.identify_left = plan.sr as usize;
        }

        let nch = sp.nch;
        let cap = slot.delay.len() / 2;
        let (pre0, pre1) = (slot.pre, sp.pre_gain);
        let post1 = if plan.panic { 0.0 } else { sp.post_gain };
        let post0 = slot.post;
        let (d0, d1) = (slot.cur_delay.min(cap - 1), sp.delay_frames.min(cap - 1));
        let wet = sp.reverb;
        let fade = (0.005 * plan.sr) as usize;
        let fx = sp.fx;
        let per_frame = plan.clock.bpm / 60.0 / sr;
        let mut svf = (0f32, 0f32, 0f32);
        let mut peak = 0f32;
        for i in 0..n {
            let t = i as f32 / n as f32;
            let pre = pre0 + (pre1 - pre0) * t;
            let post = post0 + (post1 - post0) * t;
            let beat = beat0.map(|b| b + i as f64 * per_frame);
            let mut level = 1f32;
            if let Some(b) = beat {
                if let Some(tr) = &fx.tremolo {
                    level *= tr.gain(b);
                }
                if let Some(g) = &fx.gate {
                    let target = if g.open(b) { 1.0 } else { 0.0 };
                    slot.gate += (target - slot.gate) * slot.gate_k;
                    level *= slot.gate;
                }
                if let Some(sw) = &fx.sweep
                    && i % 16 == 0
                {
                    // Zavalishin's TPT state-variable filter, retuned every 16 frames.
                    let g = (std::f64::consts::PI * sw.cutoff(b).min(0.45 * sr) / sr).tan() as f32;
                    let k = 2.0 - 1.9 * sw.resonance;
                    let a1 = 1.0 / (1.0 + g * (g + k));
                    svf = (a1, g * a1, g * g * a1);
                }
            }
            let mut y = [0f32; 2];
            for (c, yc) in y.iter_mut().take(nch).enumerate() {
                let mut x = self.new_buf[2 * i + c];
                if let Some(k) = &sp.hp {
                    x = slot.hp[c].tick(k, x);
                }
                if let Some(k) = &sp.lp {
                    x = slot.lp[c].tick(k, x);
                }
                if fx.sweep.is_some() && beat.is_some() {
                    let [ic1, ic2] = &mut slot.svf[c];
                    let (a1, a2, a3) = svf;
                    let v3 = x - *ic2;
                    let v1 = a1 * *ic1 + a2 * v3;
                    let v2 = *ic2 + a2 * *ic1 + a3 * v3;
                    *ic1 = 2.0 * v1 - *ic1;
                    *ic2 = 2.0 * v2 - *ic2;
                    x = v2;
                }
                x *= level;
                let v = slot.verb[c].tick(x);
                x = x * (1.0 - 0.5 * wet) + v * wet;
                slot.delay[2 * slot.w + c] = x * pre;
                let tap = |d: usize| slot.delay[2 * ((slot.w + cap - d) % cap) + c];
                *yc = if d0 == d1 {
                    tap(d1)
                } else {
                    tap(d0) * (1.0 - t) + tap(d1) * t
                };
            }
            slot.w = (slot.w + 1) % cap;
            if slot.identify_left > 0 {
                let k = plan.sr as usize - slot.identify_left;
                let env = (k.min(slot.identify_left) as f32 / fade as f32).min(1.0);
                let z = slot.rng.white() * IDENTIFY_LEVEL * env;
                y.iter_mut().take(nch).for_each(|s| *s += z);
                slot.identify_left -= 1;
            }
            let m = y[0].abs().max(y[1].abs()) * post;
            let g = slot.lim.gain(m) * post;
            slot.ka_phase = (slot.ka_phase + KEEP_ALIVE_HZ / sr).fract();
            let ka = (std::f64::consts::TAU * slot.ka_phase).sin() as f32 * KEEP_ALIVE;
            for (c, yc) in y.iter().take(nch).enumerate() {
                let s = yc * g + ka;
                peak = peak.max(s.abs());
                data[(off + i) * self.dev_channels + sp.dev_ch[c]] = s;
            }
        }
        slot.pre = pre1;
        slot.post = post1;
        slot.cur_delay = d1;
        self.stats.peaks[si].fetch_max(peak.to_bits(), Ordering::Relaxed);
    }
}

/// An open, running output stream on one device.
pub struct DeviceStream {
    pub device: String,
    /// Unix ms when this stream opened: raised by every reopen, also across
    /// restarts, so a calibration from an older stream reads as stale.
    pub epoch: u64,
    pub channels: usize,
    pub sr: u32,
    /// Frames per callback asked of the device (it may give another size).
    pub block: usize,
    pub stats: Arc<StreamStats>,
    pub fit: crate::clock::ClockFit,
    /// Output name → (slot, generation, its device channels).
    pub slots: indexmap::IndexMap<String, (usize, u64, Vec<u16>)>,
    pub next_gen: u64,
    tx: rtrb::Producer<Arc<StreamPlan>>,
    ret: rtrb::Consumer<Arc<StreamPlan>>,
    ts: rtrb::Consumer<(i64, u32)>,
    pending: Option<Arc<StreamPlan>>,
    _stream: cpal::Stream,
}

impl DeviceStream {
    /// [`open_block`](Self::open_block) with the files' [`BLOCK`].
    pub fn open(device: &str, sr: u32) -> Result<DeviceStream, String> {
        Self::open_block(device, sr, BLOCK)
    }

    /// Open `device` (exact name) at `sr`, f32, with every output channel it
    /// has and `block` frames per callback if it allows, playing silence
    /// until the first plan arrives.
    pub fn open_block(device: &str, sr: u32, block: usize) -> Result<DeviceStream, String> {
        let dev = crate::devices::find_output(device)
            .ok_or_else(|| format!("device {device:?} not found"))?;
        let cfgs: Vec<_> = dev
            .supported_output_configs()
            .map_err(|e| e.to_string())?
            .collect();
        let fit = cfgs
            .iter()
            .filter(|c| c.sample_format() == cpal::SampleFormat::F32)
            .filter(|c| (c.min_sample_rate()..=c.max_sample_rate()).contains(&sr))
            .max_by_key(|c| c.channels())
            .ok_or_else(|| format!("{device:?} offers no f32 output at {sr} Hz"))?;
        let channels = fit.channels() as usize;
        let buffer_size = match fit.buffer_size() {
            cpal::SupportedBufferSize::Range { min, max }
                if (*min..=*max).contains(&(block as u32)) =>
            {
                cpal::BufferSize::Fixed(block as u32)
            }
            _ => cpal::BufferSize::Default,
        };
        let config = cpal::StreamConfig {
            channels: channels as u16,
            sample_rate: sr,
            buffer_size,
        };
        let (tx, rx) = rtrb::RingBuffer::new(16);
        let (ret_tx, ret) = rtrb::RingBuffer::new(32);
        let (ts_tx, ts) = rtrb::RingBuffer::new(4096);
        let stats = Arc::new(StreamStats {
            slips: AtomicU64::new(0),
            peaks: Default::default(),
            dead: AtomicBool::new(false),
            error: Mutex::new(None),
            headroom: AtomicI64::new(i64::MAX),
            lead_ns: AtomicI64::new(0),
        });
        let srf = sr as f64;
        let mut cb = Callback {
            plan: Arc::new(StreamPlan::silent(srf)),
            rx,
            ret: ret_tx,
            ts: ts_tx,
            stats: stats.clone(),
            slots: (0..MAX_OUTPUTS_PER_DEVICE)
                .map(|i| Slot::new(srf, 0x2545_F491 + i as u32))
                .collect(),
            dev_channels: channels,
            rh: 0,
            epoch: u64::MAX,
            was_playing: false,
            xf_from: 0,
            xf_left: 0,
            xf_len: 1,
            xf_old_playing: false,
            new_buf: vec![0.0; 2 * BLOCK],
            old_buf: vec![0.0; 2 * BLOCK],
        };
        let err_stats = stats.clone();
        let stream = dev
            .build_output_stream::<f32, _, _>(
                config,
                move |d: &mut [f32], info: &cpal::OutputCallbackInfo| cb.on_data(d, info),
                move |e: cpal::Error| {
                    if matches!(
                        e.kind(),
                        cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated
                    ) {
                        err_stats.dead.store(true, Ordering::Relaxed);
                    }
                    if let Ok(mut m) = err_stats.error.lock() {
                        *m = Some(e.to_string());
                    }
                },
                None,
            )
            .map_err(|e| format!("open {device:?}: {e}"))?;
        stream
            .play()
            .map_err(|e| format!("start {device:?}: {e}"))?;
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        Ok(DeviceStream {
            device: device.to_string(),
            epoch,
            channels,
            sr,
            block,
            stats,
            fit: Default::default(),
            slots: Default::default(),
            next_gen: 1,
            tx,
            ret,
            ts,
            pending: None,
            _stream: stream,
        })
    }

    /// Queue a new plan; returned old plans are dropped here, off the audio thread.
    pub fn send(&mut self, plan: Arc<StreamPlan>) {
        self.pending = Some(plan);
        self.flush();
    }

    /// Housekeeping on the engine thread: free returned plans, deliver a
    /// pending one, feed the clock fit.
    pub fn flush(&mut self) {
        while self.ret.pop().is_ok() {}
        if let Some(p) = self.pending.take()
            && let Err(rtrb::PushError::Full(p)) = self.tx.push(p)
        {
            self.pending = Some(p);
        }
        while let Ok((t, n)) = self.ts.pop() {
            self.fit.push(t, n, self.sr as f64);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_follow_the_beat_grid() {
        // 120 bpm, beat 0 at 0.5 s into the source: one beat = 24000 frames.
        let (sr, clock) = (
            48000.0,
            BeatClock {
                bpm: 120.0,
                beat0_s: 0.5,
            },
        );
        let beat = |frame: i64| clock.beat_at(frame, sr);
        assert_eq!(beat(24_000), 0.0);
        assert_eq!(beat(48_000), 1.0);

        // A gate "x..." of 16ths opens on the beat, shuts one 16th later,
        // and opens again on the next beat; before beat 0 too.
        let mut steps = [false; MAX_PATTERN];
        steps[0] = true;
        let gate = GatePlan {
            steps,
            len: 4,
            step_beats: 0.25,
        };
        let sixteenth = 6000;
        for b in [-1i64, 0, 1, 7] {
            let f = 24_000 + b * 24_000;
            assert!(gate.open(beat(f)), "open on beat {b}");
            assert!(gate.open(beat(f + sixteenth - 1)));
            assert!(
                !gate.open(beat(f + sixteenth)),
                "shut a 16th after beat {b}"
            );
            assert!(!gate.open(beat(f - 1)), "shut just before beat {b}");
        }

        // Tremolo over 4 beats at phase 120°: full a third of the way
        // through the cycle (beat 4/3), silent half a cycle later.
        let tr = TremoloPlan {
            beats: 4.0,
            depth: 1.0,
            phase: 1.0 / 3.0,
        };
        let at = |b: f64| 24_000 + (b * 24_000.0).round() as i64;
        assert!((tr.gain(beat(at(4.0 / 3.0))) - 1.0).abs() < 1e-3);
        assert!(tr.gain(beat(at(4.0 / 3.0 + 2.0))) < 1e-3);

        // Sweep: closed at its low end on the cycle start, open half-way.
        let sw = SweepPlan {
            beats: 16.0,
            low_hz: 300.0,
            high_hz: 12000.0,
            resonance: 0.4,
            phase: 0.0,
        };
        assert!((sw.cutoff(beat(at(0.0))) - 300.0).abs() < 1e-6);
        assert!((sw.cutoff(beat(at(8.0))) - 12000.0).abs() < 1e-6);
    }
}
