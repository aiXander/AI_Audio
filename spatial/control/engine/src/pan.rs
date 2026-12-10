//! Placing a group in the room: distance-based amplitude panning (DBAP,
//! Lossius et al. 2009), the law made for irregular layouts with no sweet
//! spot assumed, such as a few speakers dropped around a living room.
//!
//! Every speaker gets `1 / d^a`, with `d` the distance from the source to
//! the speaker blurred by `b` (`d = √(dist² + b²)`), normalised so the
//! squared gains sum to 1 (constant power as it moves). `a` = 9 dB per
//! doubling of distance, a little more focused than the paper's 6 dB, so a
//! group on a speaker plays almost only there.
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

/// DBAP gains (linear) of a source at `p` over `speakers`, Σg² = 1.
pub fn dbap(p: [f64; 2], speakers: &[[f64; 2]], blur: f64) -> Vec<f64> {
    let mut g: Vec<f64> = speakers
        .iter()
        .map(|s| {
            let d2 = (p[0] - s[0]).powi(2) + (p[1] - s[1]).powi(2) + blur * blur;
            d2.powf(-ROLLOFF / 2.0)
        })
        .collect();
    let norm = g.iter().map(|x| x * x).sum::<f64>().sqrt().max(1e-12);
    g.iter_mut().for_each(|x| *x /= norm);
    g
}

/// The gain of speaker `k` alone, for the realtime callback (no allocation).
#[inline]
pub fn dbap_one(p: [f32; 2], speakers: &[[f32; 2]], k: usize, blur: f32) -> f32 {
    let mut sum = 0f32;
    let mut mine = 0f32;
    for (i, s) in speakers.iter().enumerate() {
        let d2 = (p[0] - s[0]).powi(2) + (p[1] - s[1]).powi(2) + blur * blur;
        let g = d2.powf(-(ROLLOFF as f32) / 2.0);
        sum += g * g;
        if i == k {
            mine = g;
        }
    }
    mine / sum.sqrt().max(1e-12)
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
    fn dbap_keeps_power_and_follows_the_source() {
        // The sim's three speakers: front, back-left, back-right.
        let az = |deg: f64| {
            let r = deg.to_radians();
            [1.8 * r.sin(), 1.8 * r.cos()]
        };
        let spk = [az(0.0), az(-120.0), az(120.0)];
        for p in [[0.0, 0.0], [0.0, 1.8], [1.0, -0.5], [-3.0, 2.0]] {
            for spread in [0.0, 0.5, 1.0] {
                let g = dbap(p, &spk, blur(spread));
                let power: f64 = g.iter().map(|x| x * x).sum();
                assert!((power - 1.0).abs() < 1e-9, "power {power} at {p:?}");
                // The realtime path computes the same law.
                for (k, gk) in g.iter().enumerate() {
                    let rt = dbap_one(
                        [p[0] as f32, p[1] as f32],
                        &spk.map(|s| [s[0] as f32, s[1] as f32]),
                        k,
                        blur(spread) as f32,
                    );
                    assert!((rt as f64 - gk).abs() < 1e-4);
                }
            }
        }
        // At the listener all three are equidistant: equal gains.
        let g = dbap([0.0, 0.0], &spk, blur(0.0));
        assert!(g.iter().all(|x| (x - 1.0 / 3f64.sqrt()).abs() < 1e-9));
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
