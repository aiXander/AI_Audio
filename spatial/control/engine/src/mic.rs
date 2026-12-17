//! The calibration microphone and "Measure gap" (spec 04, build step 2):
//! an input stream on `rig.mic` into lock-free rings, and the analysis of a
//! click train recorded while one output plays at a time.
//!
//! Every input callback's capture timestamp is kept, so each mic sample has
//! a host time. Folding the recording by the click train's own phase (from
//! the transport anchor) puts every click of a segment on top of each
//! other; the onset in that fold is where the output is heard, relative to
//! where the engine thinks it is heard. Outputs are compared by their
//! onsets (the gap); the onset itself is the residual latency the engine
//! does not know about.

use crate::dsp::{Biquad, Coefs};
use cpal::traits::{DeviceTrait, StreamTrait};
use serde::Serialize;
use std::sync::{Arc, Mutex};

pub struct MicStream {
    pub name: String,
    pub sr: u32,
    rx: rtrb::Consumer<f32>,
    ts: rtrb::Consumer<(i64, u32)>,
    pub error: Arc<Mutex<Option<String>>>,
    _stream: cpal::Stream,
}

impl MicStream {
    /// Open the input device with exactly this name at its own rate,
    /// channels averaged to mono. The caller refuses Bluetooth devices.
    pub fn open(name: &str) -> Result<MicStream, String> {
        let dev = crate::devices::find_input(name)
            .ok_or_else(|| format!("microphone {name:?} not found"))?;
        let def = dev
            .default_input_config()
            .map_err(|e| format!("{name:?}: {e}"))?;
        let (sr, ch) = (def.sample_rate(), def.channels() as usize);
        let config = cpal::StreamConfig {
            channels: ch as u16,
            sample_rate: sr,
            buffer_size: cpal::BufferSize::Default,
        };
        let (mut tx, rx) = rtrb::RingBuffer::new(sr as usize * 4);
        let (mut ts_tx, ts) = rtrb::RingBuffer::new(8192);
        let error = Arc::new(Mutex::new(None));
        let err2 = error.clone();
        let stream = dev
            .build_input_stream::<f32, _, _>(
                config,
                move |d: &[f32], info: &cpal::InputCallbackInfo| {
                    // Samples first, then the stamp with how many made it:
                    // the reader pops a stamp and then exactly that many.
                    let mut n = 0u32;
                    for f in d.chunks_exact(ch) {
                        if tx.push(f.iter().sum::<f32>() / ch as f32).is_err() {
                            break;
                        }
                        n += 1;
                    }
                    let t = info.timestamp().capture.as_nanos() as i64;
                    let _ = ts_tx.push((t, n));
                },
                move |e: cpal::Error| {
                    // An xrun drops one buffer; every callback carries its own
                    // capture time, so the recording stays aligned. Not fatal.
                    if e.kind() == cpal::ErrorKind::Xrun {
                        return;
                    }
                    if let Ok(mut m) = err2.lock() {
                        *m = Some(e.to_string());
                    }
                },
                None,
            )
            .map_err(|e| format!("open microphone {name:?}: {e}"))?;
        stream
            .play()
            .map_err(|e| format!("start microphone {name:?}: {e}"))?;
        Ok(MicStream {
            name: name.into(),
            sr,
            rx,
            ts,
            error,
            _stream: stream,
        })
    }

    /// Move everything captured so far into `rec`; returns the block's peak.
    pub fn drain(&mut self, rec: &mut Recording) -> f32 {
        let mut peak = 0f32;
        while let Ok((t, n)) = self.ts.pop() {
            rec.stamps.push((rec.samples.len(), t));
            for _ in 0..n {
                let Ok(x) = self.rx.pop() else { break };
                peak = peak.max(x.abs());
                rec.samples.push(x);
            }
        }
        peak
    }
}

/// A mono recording with the host time of each callback's first sample.
#[derive(Default)]
pub struct Recording {
    pub sr: u32,
    pub samples: Vec<f32>,
    /// (index of the callback's first sample, its capture time in host ns).
    pub stamps: Vec<(usize, i64)>,
}

impl Recording {
    /// Host time of sample `i`, from the latest callback stamp at or before it.
    pub fn time_of(&self, i: usize) -> Option<i64> {
        let k = self.stamps.partition_point(|s| s.0 <= i).checked_sub(1)?;
        let (i0, t0) = self.stamps[k];
        Some(t0 + ((i - i0) as f64 * 1e9 / self.sr as f64).round() as i64)
    }

    /// The first sample captured at or after host time `t`.
    pub fn index_at(&self, t: i64) -> usize {
        let k = self.stamps.partition_point(|s| s.1 <= t);
        if k == 0 {
            return 0;
        }
        let (i0, t0) = self.stamps[k - 1];
        let next = self.stamps.get(k).map_or(self.samples.len(), |s| s.0);
        (i0 + ((t - t0) as f64 * self.sr as f64 * 1e-9).ceil() as usize).min(next)
    }

    /// 32-bit float mono WAV, so a run can be re-analysed or listened to.
    pub fn write_wav(&self, path: &std::path::Path) -> std::io::Result<()> {
        let data_len = (self.samples.len() * 4) as u32;
        let mut b = Vec::with_capacity(44 + data_len as usize);
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&self.sr.to_le_bytes());
        b.extend_from_slice(&(self.sr * 4).to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&32u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        for x in &self.samples {
            b.extend_from_slice(&x.to_le_bytes());
        }
        std::fs::write(path, b)
    }
}

/// One output's measured click.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Gap {
    pub output: String,
    /// Onset after the click's scheduled heard time, wrapped to ±half a
    /// period: latency the engine doesn't know about (speaker buffer beyond
    /// macOS's report, air, the mic's own input latency). About +1 ms of it
    /// is the detector (the onset is read at 30% of the click's envelope).
    pub residual_ms: f64,
    /// Onset relative to the first measured output: + = heard later.
    pub gap_ms: f64,
    /// Click peak in the fold, dB relative to full scale.
    pub level_db: f64,
    /// Click peak over the fold's median (the noise between clicks).
    pub snr_db: f64,
    /// Loud and clean enough to trust (snr ≥ 12 dB).
    pub ok: bool,
}

/// A stretch of the recording where only `output` played.
pub struct Segment {
    pub output: String,
    pub from_ns: i64,
    pub to_ns: i64,
}

/// Fold each segment at the click period, phase-locked to the transport
/// (`host0_ns` = a host time where a click is heard), and read each click's
/// onset. High-pass at 1 kHz first: the click is a 3 kHz burst, room rumble
/// and hum are not.
pub fn analyse(rec: &Recording, host0_ns: i64, period_ns: i64, segs: &[Segment]) -> Vec<Gap> {
    let sr = rec.sr as f64;
    let hp = Coefs::highpass(1000.0, sr);
    let (mut f1, mut f2) = (Biquad::default(), Biquad::default());
    let env: Vec<f32> = rec
        .samples
        .iter()
        .map(|&x| f2.tick(&hp, f1.tick(&hp, x)).abs())
        .collect();
    let bins = ((period_ns as f64 * 1e-9 * sr).round() as usize).max(16);
    let bin_ms = period_ns as f64 * 1e-6 / bins as f64;
    let half = period_ns as f64 * 1e-6 / 2.0;
    let wrap = |ms: f64| {
        let p = 2.0 * half;
        let m = ms.rem_euclid(p);
        if m > half { m - p } else { m }
    };
    let mut out: Vec<Gap> = vec![];
    for s in segs {
        let (a, b) = (rec.index_at(s.from_ns), rec.index_at(s.to_ns));
        let mut sum = vec![0f64; bins];
        let mut cnt = vec![0u32; bins];
        for (i, e) in env.iter().enumerate().take(b).skip(a) {
            let Some(t) = rec.time_of(i) else { continue };
            let ph = (t - host0_ns).rem_euclid(period_ns);
            let k = ((ph as f64 / period_ns as f64) * bins as f64) as usize % bins;
            sum[k] += *e as f64;
            cnt[k] += 1;
        }
        let fold: Vec<f64> = sum
            .iter()
            .zip(&cnt)
            .map(|(s, &c)| if c > 0 { s / c as f64 } else { 0.0 })
            .collect();
        // 1 ms circular box smoothing.
        let w = ((0.001 * sr) as usize).max(1);
        let smooth: Vec<f64> = (0..bins)
            .map(|k| {
                (0..w)
                    .map(|j| fold[(k + bins - w / 2 + j) % bins])
                    .sum::<f64>()
                    / w as f64
            })
            .collect();
        let (m, max) =
            smooth.iter().enumerate().fold(
                (0, 0.0),
                |acc, (k, &v)| if v > acc.1 { (k, v) } else { acc },
            );
        // The first bin above 30% of the peak in the 50 ms before it: the
        // onset of the direct sound, even when a reflection is louder.
        let thr = 0.3 * max;
        let look = ((0.05 * sr) as usize).min(bins - 1);
        let on = (0..=look)
            .map(|j| (m + bins - look + j) % bins)
            .find(|&k| smooth[k] > thr)
            .unwrap_or(m);
        let mut sorted = smooth.clone();
        sorted.sort_by(f64::total_cmp);
        let floor = sorted[bins / 2].max(1e-12);
        let snr_db = 20.0 * (max.max(1e-12) / floor).log10();
        let residual_ms = wrap(on as f64 * bin_ms);
        let gap_ms = out
            .first()
            .map_or(0.0, |g0| wrap(residual_ms - g0.residual_ms));
        let r1 = |x: f64| (x * 10.0).round() / 10.0;
        out.push(Gap {
            output: s.output.clone(),
            residual_ms: r1(residual_ms),
            gap_ms: r1(gap_ms),
            level_db: r1(20.0 * max.max(1e-12).log10()),
            snr_db: r1(snr_db),
            ok: snr_db >= 12.0,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::Rng;

    /// A synthetic room: two outputs heard at known offsets after the click
    /// is due, each with noise and a louder reflection 6 ms after the direct
    /// sound, recorded in 512-frame callbacks whose stamps start mid-period.
    /// The analysis must recover the 12 ms gap and both residuals: a sign or
    /// phase error here mis-trims every speaker.
    #[test]
    fn analyse_recovers_the_gap_between_outputs() {
        let sr = 48_000u32;
        let period_ns = 1_000_000_000i64;
        let host0 = 7_250_000_000i64; // a click is heard at host0 + k·period
        let t_start = 9_123_456_789i64; // the recording starts mid-period
        let seg_s = 4usize;
        let truth = [("A", 5.0f64), ("B", 17.0)];
        let burst = (0.003 * sr as f64) as usize;
        let mut rng = Rng::new(7);
        let mut rec = Recording {
            sr,
            ..Default::default()
        };
        let n = truth.len() * seg_s * sr as usize;
        for i in 0..n {
            if i % 512 == 0 {
                rec.stamps
                    .push((i, t_start + (i as f64 * 1e9 / sr as f64).round() as i64));
            }
            let t = t_start as f64 + i as f64 * 1e9 / sr as f64;
            let off_ms = truth[i / (seg_s * sr as usize)].1;
            let mut x = 0.02 * rng.white() as f64;
            for (delay_ms, amp) in [(0.0, 0.5), (6.0, 0.9)] {
                let since =
                    (t - host0 as f64 - (off_ms + delay_ms) * 1e6).rem_euclid(period_ns as f64);
                let j = (since * 1e-9 * sr as f64) as usize;
                if j < burst {
                    let w = 0.5 - 0.5 * (std::f64::consts::TAU * j as f64 / burst as f64).cos();
                    x += amp * w * (std::f64::consts::TAU * 3000.0 * j as f64 / sr as f64).sin();
                }
            }
            rec.samples.push(x as f32);
        }
        let segs: Vec<Segment> = truth
            .iter()
            .enumerate()
            .map(|(k, (name, _))| Segment {
                output: name.to_string(),
                from_ns: t_start + (k * seg_s) as i64 * period_ns,
                to_ns: t_start + ((k + 1) * seg_s) as i64 * period_ns,
            })
            .collect();
        let g = analyse(&rec, host0, period_ns, &segs);
        assert_eq!(g.len(), 2);
        assert!(g.iter().all(|x| x.ok), "{g:?}");
        assert!((g[1].gap_ms - 12.0).abs() <= 0.3, "{g:?}");
        for (x, (_, off)) in g.iter().zip(truth) {
            // onset read at 30% of the envelope: up to ~1.5 ms after the true start
            assert!(
                (0.0..=1.5).contains(&(x.residual_ms - off)),
                "{} residual {} vs {off}",
                x.output,
                x.residual_ms
            );
        }
    }
}
