//! One `cpal` output stream per device, and its realtime callback.
//!
//! The engine thread builds an immutable [`StreamPlan`] (sources, anchor,
//! per-output strip, delay and gains) and hands it over a lock-free ring;
//! the callback swaps it in at the top of a buffer and hands the old one
//! back, so it is freed on the engine thread. The callback never allocates,
//! locks or logs.
//!
//! Per output, in order (spec 04 *Engine rules*): routed groups summed →
//! high-pass, low-pass, reverb → strip gain and mute → delay line `D` →
//! identify burst → correction and master gain (`panic` zeroes it) →
//! −1 dBFS limiter → −72 dBFS keep-alive → device channels.

use crate::dsp::{Biquad, Coefs, Freeverb, Limiter, Rng};
use crate::session::{MAX_DELAY_MS, MAX_OUTPUTS_PER_DEVICE};
use crate::source::Buffer;
use cpal::traits::{DeviceTrait, StreamTrait};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Frames per callback asked of every device (Bluetooth already costs
/// 150–350 ms, so a big block is free and absorbs jitter).
pub const BLOCK: usize = 2048;
/// Routes one output can sum.
pub const MAX_ROUTES: usize = 16;
const SLIP_MS: f64 = 2.0;
const XFADE_MS: f64 = 10.0;
const KEEP_ALIVE: f32 = 2.5e-4; // −72 dBFS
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoutePlan {
    pub src: usize,
    pub ch: [usize; 2],
    /// 1 = mono group, 2 = stereo.
    pub nch: usize,
    pub gain: f32,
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
}

pub struct StreamPlan {
    pub sr: f64,
    pub anchor: Anchor,
    pub panic: bool,
    pub sources: Vec<Arc<Buffer>>,
    pub slots: Vec<SlotPlan>,
}

impl StreamPlan {
    pub fn silent(sr: f64) -> StreamPlan {
        StreamPlan {
            sr,
            anchor: Anchor::default(),
            panic: false,
            sources: vec![],
            slots: vec![SlotPlan::default(); MAX_OUTPUTS_PER_DEVICE],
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
/// (interleaved stereo), gains ramping linearly from `cur` to the plan's.
#[allow(clippy::too_many_arguments)]
fn render(
    plan: &StreamPlan,
    sp: &SlotPlan,
    cur: &[f32; MAX_ROUTES],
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
        let (g0, g1) = (cur[k], r.gain);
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
        for (k, r) in sp.routes.iter().enumerate().take(MAX_ROUTES) {
            let key = (r.src, r.ch[0], r.ch[1]);
            if slot.route_key[k] != key {
                slot.route_key[k] = key;
                slot.route_cur[k] = r.gain;
            }
        }
        let playing = plan.anchor.playing;
        render(
            plan,
            sp,
            &slot.route_cur,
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
        for (k, r) in sp.routes.iter().enumerate().take(MAX_ROUTES) {
            slot.route_cur[k] = r.gain;
        }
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
        let mut peak = 0f32;
        for i in 0..n {
            let t = i as f32 / n as f32;
            let pre = pre0 + (pre1 - pre0) * t;
            let post = post0 + (post1 - post0) * t;
            let mut y = [0f32; 2];
            for (c, yc) in y.iter_mut().take(nch).enumerate() {
                let mut x = self.new_buf[2 * i + c];
                if let Some(k) = &sp.hp {
                    x = slot.hp[c].tick(k, x);
                }
                if let Some(k) = &sp.lp {
                    x = slot.lp[c].tick(k, x);
                }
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
            for (c, yc) in y.iter().take(nch).enumerate() {
                let s = yc * g + slot.rng.white() * KEEP_ALIVE;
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
    /// Open `device` (exact name) at `sr`, f32, with every output channel it
    /// has, playing silence until the first plan arrives.
    pub fn open(device: &str, sr: u32) -> Result<DeviceStream, String> {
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
                if (*min..=*max).contains(&(BLOCK as u32)) =>
            {
                cpal::BufferSize::Fixed(BLOCK as u32)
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
