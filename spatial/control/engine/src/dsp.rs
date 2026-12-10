//! The strip's building blocks: biquads, a Freeverb port, the −1 dBFS
//! limiter and a noise generator. All state is allocated up front; `process`
//! calls never allocate.

pub fn db(x: f64) -> f64 {
    10f64.powf(x / 20.0)
}

/// RBJ cookbook biquad coefficients, normalised (a0 = 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coefs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coefs {
    fn rbj(f: f64, sr: f64, high: bool) -> Coefs {
        let w = 2.0 * std::f64::consts::PI * (f / sr).min(0.49);
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let (b0, b1) = if high {
            ((1.0 + c) / 2.0, -(1.0 + c))
        } else {
            ((1.0 - c) / 2.0, 1.0 - c)
        };
        Coefs {
            b0: (b0 / a0) as f32,
            b1: (b1 / a0) as f32,
            b2: (b0 / a0) as f32,
            a1: (-2.0 * c / a0) as f32,
            a2: ((1.0 - alpha) / a0) as f32,
        }
    }
    /// 12 dB/oct Butterworth high-pass.
    pub fn highpass(f: f64, sr: f64) -> Coefs {
        Coefs::rbj(f, sr, true)
    }
    /// 12 dB/oct Butterworth low-pass.
    pub fn lowpass(f: f64, sr: f64) -> Coefs {
        Coefs::rbj(f, sr, false)
    }
}

/// Transposed direct form II state.
#[derive(Clone, Copy, Default)]
pub struct Biquad {
    z1: f32,
    z2: f32,
}

impl Biquad {
    #[inline]
    pub fn tick(&mut self, c: &Coefs, x: f32) -> f32 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }
}

struct Comb {
    buf: Vec<f32>,
    i: usize,
    store: f32,
}

impl Comb {
    #[inline]
    fn tick(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let y = self.buf[self.i];
        self.store = y * (1.0 - damp) + self.store * damp;
        self.buf[self.i] = x + self.store * feedback;
        self.i = (self.i + 1) % self.buf.len();
        y
    }
}

struct Allpass {
    buf: Vec<f32>,
    i: usize,
}

impl Allpass {
    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let b = self.buf[self.i];
        self.buf[self.i] = x + b * 0.5;
        self.i = (self.i + 1) % self.buf.len();
        b - x
    }
}

/// One channel of Jezar's Freeverb (room 0.5, damp 0.5), tunings scaled
/// from 44.1 kHz. `spread` offsets the right channel's tunings.
pub struct Freeverb {
    combs: Vec<Comb>,
    allpasses: Vec<Allpass>,
}

const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASSES: [usize; 4] = [556, 441, 341, 225];

impl Freeverb {
    pub fn new(sr: f64, spread: usize) -> Freeverb {
        let n = |t: usize| (((t + spread) as f64) * sr / 44100.0).round().max(1.0) as usize;
        Freeverb {
            combs: COMBS
                .iter()
                .map(|&t| Comb {
                    buf: vec![0.0; n(t)],
                    i: 0,
                    store: 0.0,
                })
                .collect(),
            allpasses: ALLPASSES
                .iter()
                .map(|&t| Allpass {
                    buf: vec![0.0; n(t)],
                    i: 0,
                })
                .collect(),
        }
    }

    /// The wet signal for one input sample.
    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        const FEEDBACK: f32 = 0.84; // room 0.5 · 0.28 + 0.7
        const DAMP: f32 = 0.2; // damp 0.5 · 0.4
        let input = x * 0.015;
        let mut y = 0.0;
        for c in &mut self.combs {
            y += c.tick(input, FEEDBACK, DAMP);
        }
        for a in &mut self.allpasses {
            y = a.tick(y);
        }
        y * 3.0
    }

    pub fn clear(&mut self) {
        for c in &mut self.combs {
            c.buf.fill(0.0);
            c.store = 0.0;
        }
        for a in &mut self.allpasses {
            a.buf.fill(0.0);
        }
    }
}

/// Peak limiter at −1 dBFS, channel-linked, instant attack and 50 ms
/// release. No lookahead: an over is clamped on its own sample, so the
/// ceiling holds exactly.
pub struct Limiter {
    gain: f32,
    release: f32,
}

pub const CEILING: f32 = 0.891_250_9; // −1 dBFS

impl Limiter {
    pub fn new(sr: f64) -> Limiter {
        Limiter {
            gain: 1.0,
            release: (1.0 - (-1.0 / (0.05 * sr)).exp()) as f32,
        }
    }
    /// Gain for a frame whose loudest channel is `peak`.
    #[inline]
    pub fn gain(&mut self, peak: f32) -> f32 {
        self.gain += (1.0 - self.gain) * self.release;
        if peak * self.gain > CEILING {
            self.gain = CEILING / peak;
        }
        self.gain
    }
}

/// xorshift32 white noise in [−1, 1).
pub struct Rng(u32);

impl Rng {
    pub fn new(seed: u32) -> Rng {
        Rng(seed.max(1))
    }
    #[inline]
    pub fn white(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}
