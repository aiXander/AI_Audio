//! The master clock and the per-device clock fit (spec 04 *Clock*).
//!
//! The master clock is the Mac's monotonic host time in nanoseconds, the same
//! base as `cpal`'s `StreamInstant` on CoreAudio (`mach_absolute_time`
//! scaled by the timebase), so callback timestamps compare directly.

use std::collections::VecDeque;

/// Host time in ns, comparable with `cpal::StreamInstant::as_nanos()`.
pub fn now_ns() -> i64 {
    #[cfg(target_vendor = "apple")]
    {
        unsafe extern "C" {
            fn clock_gettime_nsec_np(clock_id: libc::clockid_t) -> u64;
        }
        // SAFETY: libSystem call with no pointers. CLOCK_UPTIME_RAW is
        // mach_absolute_time in ns, cpal's StreamInstant base.
        unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) as i64 }
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: valid out pointer.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        ts.tv_sec as i64 * 1_000_000_000 + ts.tv_nsec as i64
    }
}

/// Running fit of a stream's frame count against host time over the last
/// `WINDOW_S`, fed one point per callback by the engine thread. Its slope is
/// the device clock's rate; the residual says how well callback timestamps
/// track it. Also counts underruns: a callback arriving more than 1.5× the
/// previous buffer's duration late (cpal's CoreAudio backend reports no xrun).
#[derive(Default)]
pub struct ClockFit {
    points: VecDeque<(i64, u64)>,
    frames: u64,
    last: Option<(i64, u32)>,
    seen: u64,
    pub underruns: u64,
}

const WINDOW_S: f64 = 60.0;
/// Callbacks ignored for underrun counting while the stream settles.
const SETTLE: u64 = 16;

impl ClockFit {
    pub fn push(&mut self, t_ns: i64, frames: u32, sr: f64) {
        if let Some((pt, pf)) = self.last
            && self.seen > SETTLE
            && (t_ns - pt) as f64 > 1.5e9 * pf as f64 / sr
        {
            self.underruns += 1;
        }
        self.seen += 1;
        self.last = Some((t_ns, frames));
        self.points.push_back((t_ns, self.frames));
        self.frames += frames as u64;
        while let Some(&(t0, _)) = self.points.front() {
            if (t_ns - t0) as f64 > WINDOW_S * 1e9 {
                self.points.pop_front();
            } else {
                break;
            }
        }
    }

    /// (ppm of the device clock against host time, rms residual in ms).
    pub fn estimate(&self, sr: f64) -> Option<(f64, f64)> {
        let n = self.points.len();
        if n < 32 {
            return None;
        }
        let (t0, f0) = self.points[0];
        let xs = || self.points.iter().map(|&(t, _)| (t - t0) as f64 * 1e-9);
        let ys = || self.points.iter().map(|&(_, f)| (f - f0) as f64);
        let nf = n as f64;
        let mx = xs().sum::<f64>() / nf;
        let my = ys().sum::<f64>() / nf;
        let sxy: f64 = xs().zip(ys()).map(|(x, y)| (x - mx) * (y - my)).sum();
        let sxx: f64 = xs().map(|x| (x - mx).powi(2)).sum();
        if sxx <= 0.0 {
            return None;
        }
        let slope = sxy / sxx; // frames per second
        let ss: f64 = xs()
            .zip(ys())
            .map(|(x, y)| (y - (my + slope * (x - mx))).powi(2))
            .sum();
        let resid_ms = (ss / nf).sqrt() / slope * 1e3;
        Some(((slope / sr - 1.0) * 1e6, resid_ms))
    }
}
