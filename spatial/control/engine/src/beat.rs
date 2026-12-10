//! A beat grid for any loaded file, so the tempo-synced effects and the
//! spin lock to the music with nothing set by hand.
//!
//! An onset envelope (log-energy rise of the high-passed mono mix, 5 ms
//! hops, local mean removed) is folded at candidate beat periods: the
//! score of (bpm, phase) is the mean envelope on the beats it predicts.
//! Coarse search 78–180 BPM, then fine; a near-tie with double the tempo
//! (within 70%) goes to the faster one: half a tempo scores as well or
//! better on its own beats, a backbeat snare included.
//! When the tempo is known (a manifest or the studio's sidecar), only the
//! phase is searched.

use serde::Serialize;

const MIN_BPM: f64 = 78.0;
const MAX_BPM: f64 = 180.0;
/// Analyse at most this much of the file.
const MAX_SECONDS: f64 = 240.0;

/// Where beat 0 falls (seconds into the source) and the tempo.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Grid {
    pub bpm: f64,
    pub beat0_s: f64,
    /// "detected", "manifest", "sidecar" or "scene".
    pub from: String,
}

struct Env {
    v: Vec<f32>,
    /// Hops per second.
    rate: f64,
}

impl Env {
    #[inline]
    fn at(&self, x: f64) -> f32 {
        let i = x as usize;
        let f = (x - i as f64) as f32;
        match (self.v.get(i), self.v.get(i + 1)) {
            (Some(a), Some(b)) => a + (b - a) * f,
            (Some(a), None) => *a,
            _ => 0.0,
        }
    }

    /// Best (score, phase in hops) for a beat period of `p` hops.
    fn fold(&self, p: f64, phase_step: f64) -> (f64, f64) {
        let n = self.v.len() as f64;
        let mut best = (0.0, 0.0);
        let mut ph = 0.0;
        while ph < p {
            let (mut sum, mut k) = (0.0f64, 0.0f64);
            let mut x = ph;
            while x < n - 1.0 {
                sum += self.at(x) as f64;
                k += 1.0;
                x += p;
            }
            let s = if k > 0.0 { sum / k } else { 0.0 };
            if s > best.0 {
                best = (s, ph);
            }
            ph += phase_step;
        }
        best
    }

    fn period(&self, bpm: f64) -> f64 {
        60.0 / bpm * self.rate
    }
}

fn envelope(data: &[f32], channels: usize, sr: f64) -> Env {
    let hop = (sr / 200.0).round().max(1.0) as usize;
    let frames = (data.len() / channels.max(1)).min((MAX_SECONDS * sr) as usize);
    // Two bands: the full mix (kicks, bass) and its first difference (a
    // gentle high-pass: hats, snares); each log-compressed, their rises summed.
    let mut bands: [Vec<f32>; 2] = Default::default();
    let (mut prev, mut acc, mut n) = (0f32, [0f32; 2], 0);
    for f in 0..frames {
        let x: f32 = data[f * channels..(f + 1) * channels].iter().sum();
        let d = x - prev;
        prev = x;
        acc[0] += x * x;
        acc[1] += d * d;
        n += 1;
        if n == hop {
            bands[0].push((1.0 + 1e2 * acc[0] / hop as f32).ln());
            bands[1].push((1.0 + 1e3 * acc[1] / hop as f32).ln());
            acc = [0.0; 2];
            n = 0;
        }
    }
    let len = bands[0].len();
    let mut rise: Vec<f32> = (0..len)
        .map(|i| {
            if i == 0 {
                return 0.0;
            }
            bands.iter().map(|b| (b[i] - b[i - 1]).max(0.0)).sum()
        })
        .collect();
    // Remove the local mean (1 s) so loud passages don't outvote the beat.
    let w = 100usize;
    let mut csum = vec![0f32; rise.len() + 1];
    for (i, r) in rise.iter().enumerate() {
        csum[i + 1] = csum[i] + r;
    }
    for i in 0..rise.len() {
        let (a, b) = (i.saturating_sub(w), (i + w).min(rise.len()));
        let mean = (csum[b] - csum[a]) / (b - a) as f32;
        rise[i] = (rise[i] - mean).max(0.0);
    }
    Env {
        v: rise,
        rate: sr / hop as f64,
    }
}

/// The grid of interleaved `data`; `bpm` known = search the phase only.
pub fn detect(data: &[f32], channels: usize, sr: f64, bpm: Option<f64>) -> Option<(f64, f64)> {
    let env = envelope(data, channels, sr);
    if env.v.len() < (env.rate * 4.0) as usize || env.v.iter().all(|&x| x == 0.0) {
        return None;
    }
    let score = |b: f64, step: f64| env.fold(env.period(b), step);
    let bpm = match bpm {
        Some(b) => b,
        None => {
            let coarse = |lo: f64, hi: f64, step: f64| {
                let mut best = (0.0, lo);
                let mut b = lo;
                while b <= hi {
                    let s = score(b, 1.0).0;
                    if s > best.0 {
                        best = (s, b);
                    }
                    b += step;
                }
                best
            };
            let (_, b) = coarse(MIN_BPM, MAX_BPM, 0.5);
            let (s, b) = coarse(b - 0.6, b + 0.6, 0.02);
            let double = 2.0 * b;
            if double <= MAX_BPM {
                let (s2, b2) = coarse(double - 0.1, double + 0.1, 0.02);
                if s2 >= 0.7 * s { b2 } else { b }
            } else {
                b
            }
        }
    };
    let (_, ph) = score(bpm, 0.25);
    Some((bpm, ph / env.rate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::Rng;

    /// A drum loop: kick on every beat, a quieter hat on the off-beat,
    /// a snare on 2 and 4, over noise.
    fn loop_track(bpm: f64, beat0: f64, seconds: f64, sr: f64) -> Vec<f32> {
        let n = (seconds * sr) as usize;
        let mut rng = Rng::new(7);
        let mut x: Vec<f32> = (0..n).map(|_| rng.white() * 0.01).collect();
        let mut hit = |t: f64, amp: f32, decay_s: f64, tone: f64| {
            let start = (t * sr) as usize;
            for i in 0..(0.12 * sr) as usize {
                if start + i >= n {
                    break;
                }
                let e = (-(i as f64) / (decay_s * sr)).exp() as f32;
                let s = if tone > 0.0 {
                    (std::f64::consts::TAU * tone * i as f64 / sr).sin() as f32
                } else {
                    rng.white()
                };
                x[start + i] += amp * e * s;
            }
        };
        let period = 60.0 / bpm;
        let mut k = 0;
        let mut t = beat0;
        while t < seconds {
            hit(t, 0.8, 0.04, 60.0);
            if k % 2 == 1 {
                hit(t, 0.4, 0.05, 0.0);
            }
            hit(t + period / 2.0, 0.25, 0.01, 0.0);
            k += 1;
            t += period;
        }
        x
    }

    #[test]
    fn detects_tempo_and_downbeat_of_a_drum_loop() {
        let sr = 48000.0;
        for (bpm, beat0) in [(128.0, 0.31), (174.0, 0.05), (92.0, 0.6)] {
            let x = loop_track(bpm, beat0, 30.0, sr);
            let (b, p) = detect(&x, 1, sr, None).expect("a grid");
            assert!((b - bpm).abs() < 0.1, "bpm {b} for {bpm}");
            // Beat 0 lands on a kick: within 10 ms of one, modulo the period.
            let period = 60.0 / bpm;
            let off = ((p - beat0) / period).rem_euclid(1.0) * period;
            let err = off.min(period - off);
            assert!(
                err < 0.010,
                "beat0 {p} vs {beat0} at {bpm} bpm: {err} s off"
            );
            // Given the tempo (a sidecar), the phase comes out the same.
            let (_, p2) = detect(&x, 1, sr, Some(bpm)).unwrap();
            assert!((p2 - p).abs() < 0.005);
        }
    }
}
