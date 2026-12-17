//! Placing a group in the room: distance-based amplitude panning (DBAP,
//! Lossius et al. 2009), the law made for irregular layouts with no sweet
//! spot assumed, such as a few speakers dropped around a living room, times
//! the source's distance from the listener.
//!
//! **Share.** Every speaker gets `1 / d^a`, with `d` the distance from the
//! source to the speaker blurred by `b` (`d = √(dist² + b²)`), normalised so
//! the squared shares sum to 1. `a` = 9 dB per doubling of distance, a little
//! more focused than the paper's 6 dB, so a group on a speaker plays almost
//! only there.
//!
//! **Level.** DBAP alone keeps the power constant wherever the source goes.
//! A real source is quieter the further it is from the listener: the inverse
//! distance law, −6 dB per doubling, `L = √((R² + N²) / (r² + N²))` with `r`
//! the source's distance from the listener, `R` the speakers' mean distance
//! (a source out at the speakers plays at full level) and `N = R/2` the near
//! field that keeps it finite at the listener (+7 dB at most). The boost
//! inside the ring is capped so no speaker plays louder than it does with a
//! source sitting on it (the output limiter has no lookahead); the ratios
//! between speakers stay DBAP's.
//!
//! Coordinates are metres from the listener: x to the right, y to the
//! front (the sim's azimuth 0 = front, 90 = right).

use crate::session::Rig;
use indexmap::IndexMap;

/// Rolloff exponent: 9 dB per doubling of distance.
const ROLLOFF: f64 = 9.0 / 6.0206;
/// Radius of the default ring.
pub const RING_M: f64 = 2.0;

/// Spread 0–1 → blur in metres: 0 keeps a group on its nearest speaker,
/// 1 fills the room almost evenly.
pub fn blur(spread: f64) -> f64 {
    0.15 + 2.85 * spread.clamp(0.0, 1.0)
}

/// Where each output stands: its `pos`, or the default ring (radius
/// [`RING_M`], first output in front, the rest clockwise evenly spaced,
/// which matches `sim/configs/layout.toml` for three speakers).
pub fn positions(rig: &Rig) -> IndexMap<String, [f64; 2]> {
    let n = rig.outputs.len().max(1) as f64;
    rig.outputs
        .iter()
        .enumerate()
        .map(|(i, (name, o))| {
            let az = std::f64::consts::TAU * i as f64 / n;
            let ring = [RING_M * az.sin(), RING_M * az.cos()];
            (name.clone(), o.pos.unwrap_or(ring))
        })
        .collect()
}

/// Gains (linear) of a source at `p` over `speakers`: [`dbap_one`] for each.
pub fn dbap(p: [f64; 2], speakers: &[[f64; 2]], blur: f64) -> Vec<f64> {
    let p = [p[0] as f32, p[1] as f32];
    let spk: Vec<[f32; 2]> = speakers.iter().map(|s| [s[0] as f32, s[1] as f32]).collect();
    (0..spk.len()).map(|k| dbap_one(p, &spk, k, blur as f32) as f64).collect()
}

/// The gain of speaker `k` alone: its DBAP share times the source's level by
/// its distance from the listener (see the module doc). Allocation-free, for
/// the realtime callback.
#[inline]
pub fn dbap_one(p: [f32; 2], speakers: &[[f32; 2]], k: usize, blur: f32) -> f32 {
    let (mut sum, mut max, mut mine, mut ring) = (0f32, 0f32, 0f32, 0f32);
    for (i, s) in speakers.iter().enumerate() {
        let d2 = (p[0] - s[0]).powi(2) + (p[1] - s[1]).powi(2) + blur * blur;
        let g = d2.powf(-(ROLLOFF as f32) / 2.0);
        sum += g * g;
        max = max.max(g);
        ring += s[0].hypot(s[1]);
        if i == k {
            mine = g;
        }
    }
    let norm = sum.sqrt().max(1e-12);
    let r = (ring / speakers.len().max(1) as f32).max(0.5);
    let near2 = r * r / 4.0;
    let level = ((r * r + near2) / (p[0] * p[0] + p[1] * p[1] + near2)).sqrt();
    mine / norm * level.min(norm / max.max(1e-12))
}

/// `p` turned clockwise around the listener by `turns` (1 = a full turn).
#[inline]
pub fn rotate(p: [f32; 2], turns: f64) -> [f32; 2] {
    let (s, c) = (std::f64::consts::TAU * turns).sin_cos();
    let (s, c) = (s as f32, c as f32);
    // Clockwise seen from above (front → right): x' = x c + y s, y' = −x s + y c.
    [p[0] * c + p[1] * s, -p[0] * s + p[1] * c]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_follows_the_source_and_its_distance() {
        // The sim's three speakers: front, back-left, back-right, 1.8 m out.
        let az = |deg: f64| {
            let r = deg.to_radians();
            [1.8 * r.sin(), 1.8 * r.cos()]
        };
        let spk = [az(0.0), az(-120.0), az(120.0)];
        let power = |g: &[f64]| g.iter().map(|x| x * x).sum::<f64>();
        let db = |x: f64| 10.0 * x.log10();
        // Out at the speakers' distance: full level, power 1, wherever it is.
        for p in [az(0.0), az(60.0), az(200.0)] {
            for spread in [0.0, 0.5, 1.0] {
                let g = dbap(p, &spk, blur(spread));
                assert!((power(&g) - 1.0).abs() < 1e-4, "power at {p:?}");
            }
        }
        // Further out: −6 dB per doubling of distance, give or take the near field.
        let far = db(power(&dbap([0.0, 7.2], &spk, blur(0.2))));
        let farther = db(power(&dbap([0.0, 14.4], &spk, blur(0.2))));
        assert!(far < -9.0 && (far - farther - 6.0).abs() < 0.5, "{far} {farther}");
        // At the listener: equal gains, louder than out at the ring, but no
        // speaker above the 1.0 a source sitting on it gets.
        let g = dbap([0.0, 0.0], &spk, blur(0.2));
        assert!(g.iter().all(|x| (x - g[0]).abs() < 1e-6) && power(&g) > 2.0);
        assert!(g[0] <= 1.0 + 1e-6);
        // On a speaker, focused: that speaker carries nearly everything
        // (others ≥ 20 dB down); spread fills the room again.
        let g = dbap(spk[0], &spk, blur(0.0));
        assert!(g[0] > 0.99 && 20.0 * (g[0] / g[1]).log10() > 20.0);
        let g = dbap(spk[0], &spk, blur(1.0));
        assert!(20.0 * (g[0] / g[1]).log10() < 6.0);
        // A quarter turn clockwise takes the front to the right.
        let r = rotate([0.0, 2.0], 0.25);
        assert!((r[0] - 2.0).abs() < 1e-5 && r[1].abs() < 1e-5);
    }
}
