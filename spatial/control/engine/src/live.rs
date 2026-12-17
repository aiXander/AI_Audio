//! A live input as a source: an input device (BlackHole carrying Spotify,
//! an interface) captured into a lock-free ring that every output callback
//! reads at its own position, exactly like a decoded file.
//!
//! Frame `k` of the ring is the `k`-th frame captured since the stream
//! opened; every input callback's capture stamp ties frames to host time.
//! The engine places the transport anchor so the frame captured at `t` is
//! heard at `t + E + base` (`E`: the engine's own latency, tuned in
//! `engine.rs` from the headroom each output callback reports).

use cpal::traits::{DeviceTrait, StreamTrait};
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// Ring length. Readers sit `E` (well under 4 s) behind the writer.
const RING_SECONDS: f64 = 8.0;
/// Readable history: frames older than this may be overwritten mid-read.
const READABLE_SECONDS: f64 = 6.0;
/// Frames per input callback asked of the device (smaller = less latency).
pub const INPUT_BLOCK: u32 = 64;

/// Single writer (the input callback), many readers (the output callbacks).
/// Samples are f32 bits in atomics, so a reader racing the writer reads a
/// stale or a new sample, never a torn one; `written` is published after the
/// samples it covers.
pub struct Ring {
    pub channels: usize,
    cap: usize,
    readable: i64,
    data: Box<[AtomicU32]>,
    written: AtomicI64,
}

impl Ring {
    pub fn new(channels: usize, sr: u32) -> Ring {
        let cap = (RING_SECONDS * sr as f64) as usize;
        Ring {
            channels,
            cap,
            readable: (READABLE_SECONDS * sr as f64) as i64,
            data: (0..cap * channels).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicI64::new(0),
        }
    }

    /// Append interleaved frames (input callback only).
    pub fn push(&self, d: &[f32]) {
        let w = self.written.load(Ordering::Relaxed);
        let n = d.len() / self.channels;
        for (i, x) in d.iter().enumerate() {
            let f = (w as usize + i / self.channels) % self.cap;
            self.data[f * self.channels + i % self.channels].store(x.to_bits(), Ordering::Relaxed);
        }
        self.written.store(w + n as i64, Ordering::Release);
    }

    /// Frames captured so far.
    #[inline]
    pub fn written(&self) -> i64 {
        self.written.load(Ordering::Acquire)
    }

    /// The ring frame holding source position `pos`, if captured and not yet overwritten.
    #[inline]
    pub fn frame_at(&self, pos: i64) -> Option<usize> {
        let w = self.written();
        (pos < w && pos >= 0 && pos >= w - self.readable).then(|| pos as usize % self.cap)
    }

    #[inline]
    pub fn sample(&self, frame: usize, ch: usize) -> f32 {
        f32::from_bits(self.data[frame * self.channels + ch].load(Ordering::Relaxed))
    }

    /// The last `frames` captured (interleaved) and the position of the first.
    pub fn recent(&self, frames: usize) -> (i64, Vec<f32>) {
        let w = self.written();
        let n = (frames as i64).min(w).min(self.readable) as usize;
        let start = w - n as i64;
        let mut out = Vec::with_capacity(n * self.channels);
        for p in start..w {
            let f = p as usize % self.cap;
            out.extend((0..self.channels).map(|c| self.sample(f, c)));
        }
        (start, out)
    }
}

/// The open input stream (engine thread only: a `cpal::Stream` stays put).
pub struct LiveInput {
    pub name: String,
    pub ring: Arc<Ring>,
    /// (capture host time of a callback's first frame, its position).
    stamps: rtrb::Consumer<(i64, i64)>,
    pub error: Arc<Mutex<Option<String>>>,
    _stream: cpal::Stream,
}

impl LiveInput {
    /// Open the input device with exactly this name at `sr`, every channel it has.
    pub fn open(name: &str, sr: u32) -> Result<LiveInput, String> {
        let dev =
            crate::devices::find_input(name).ok_or_else(|| format!("input {name:?} not found"))?;
        let fit = dev
            .supported_input_configs()
            .map_err(|e| e.to_string())?
            .filter(|c| c.sample_format() == cpal::SampleFormat::F32)
            .filter(|c| (c.min_sample_rate()..=c.max_sample_rate()).contains(&sr))
            .max_by_key(|c| c.channels())
            .ok_or_else(|| format!("{name:?} offers no f32 input at {sr} Hz"))?;
        let ch = fit.channels() as usize;
        let buffer_size = match fit.buffer_size() {
            cpal::SupportedBufferSize::Range { min, max }
                if (*min..=*max).contains(&INPUT_BLOCK) =>
            {
                cpal::BufferSize::Fixed(INPUT_BLOCK)
            }
            _ => cpal::BufferSize::Default,
        };
        let config = cpal::StreamConfig {
            channels: ch as u16,
            sample_rate: sr,
            buffer_size,
        };
        let ring = Arc::new(Ring::new(ch, sr));
        let (mut tx, stamps) = rtrb::RingBuffer::new(4096);
        let error = Arc::new(Mutex::new(None));
        let (w, err2) = (ring.clone(), error.clone());
        let stream = dev
            .build_input_stream::<f32, _, _>(
                config,
                move |d: &[f32], info: &cpal::InputCallbackInfo| {
                    let k = w.written.load(Ordering::Relaxed);
                    w.push(d);
                    let _ = tx.push((info.timestamp().capture.as_nanos() as i64, k));
                },
                move |e: cpal::Error| {
                    if e.kind() == cpal::ErrorKind::Xrun {
                        return; // one dropped buffer, not a failed input
                    }
                    if let Ok(mut m) = err2.lock() {
                        *m = Some(e.to_string());
                    }
                },
                None,
            )
            .map_err(|e| format!("open input {name:?}: {e}"))?;
        stream
            .play()
            .map_err(|e| format!("start input {name:?}: {e}"))?;
        Ok(LiveInput {
            name: name.into(),
            ring,
            stamps,
            error,
            _stream: stream,
        })
    }

    /// Host time frame 0 was captured, from the newest stamp (`None` before the first callback).
    pub fn frame0_ns(&mut self, sr: f64) -> Option<i64> {
        let mut last = None;
        while let Ok(s) = self.stamps.pop() {
            last = Some(s);
        }
        last.map(|(t, k)| t - (k as f64 * 1e9 / sr).round() as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_ring_serves_only_captured_frames() {
        // An output reading a frame not yet captured, or one already
        // overwritten, would play garbage silently: both must read as None.
        let sr = 1000; // cap 8000 frames, readable 6000
        let r = Ring::new(2, sr);
        assert_eq!(r.frame_at(0), None);
        for k in 0..10_000 {
            r.push(&[k as f32, -(k as f32)]);
        }
        let at = |p: i64| r.frame_at(p).map(|f| (r.sample(f, 0), r.sample(f, 1)));
        assert_eq!(at(9_999), Some((9_999.0, -9_999.0)));
        assert_eq!(at(10_000), None, "not captured yet");
        assert_eq!(at(4_000), Some((4_000.0, -4_000.0)));
        assert_eq!(at(3_999), None, "past the readable history");
        let (start, v) = r.recent(3);
        assert_eq!(
            (start, v),
            (
                9_997,
                vec![9_997.0, -9_997.0, 9_998.0, -9_998.0, 9_999.0, -9_999.0]
            )
        );
    }
}
