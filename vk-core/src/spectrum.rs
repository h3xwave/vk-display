//! Fixed, display-only spectrum. The caller supplies transient mono mix samples.
use std::f32::consts::TAU;

pub const WINDOW: usize = 1024;
const EDGES_HZ: [u32; 9] = [40, 120, 250, 500, 1000, 2000, 4000, 8000, 16_000];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bands([u8; EDGES_HZ.len() - 1]);

impl Bands {
    pub const fn levels(self) -> [u8; EDGES_HZ.len() - 1] {
        self.0
    }
}

pub struct Spectrum {
    window: [f32; WINDOW],
    twiddle: [(f32, f32); WINDOW / 2],
    bins: [(f32, f32); WINDOW],
    ranges: [(usize, usize); EDGES_HZ.len() - 1],
    filled: usize,
}

impl Spectrum {
    pub fn new(sample_rate: u32) -> Option<Self> {
        if !(32_000..=96_000).contains(&sample_rate) {
            return None;
        }
        let bin = |hz: u32| (hz as usize * WINDOW).div_ceil(sample_rate as usize);
        Some(Self {
            window: std::array::from_fn(|i| {
                0.5 - 0.5 * (TAU * i as f32 / (WINDOW - 1) as f32).cos()
            }),
            twiddle: std::array::from_fn(|i| {
                let (sin, cos) = (-TAU * i as f32 / WINDOW as f32).sin_cos();
                (cos, sin)
            }),
            bins: [(0., 0.); WINDOW],
            ranges: std::array::from_fn(|i| (bin(EDGES_HZ[i]), bin(EDGES_HZ[i + 1]))),
            filled: 0,
        })
    }

    /// A missing/discontinuous stream must not complete a window with old samples.
    pub fn reset(&mut self) {
        self.filled = 0;
    }

    pub fn push(&mut self, sample: f32) -> Option<Bands> {
        if !sample.is_finite() {
            self.reset();
            return None;
        }
        let i = self.filled;
        let reversed = i.reverse_bits() >> (usize::BITS - WINDOW.trailing_zeros());
        self.bins[reversed] = (sample.clamp(-1., 1.) * self.window[i], 0.);
        self.filled += 1;
        if self.filled < WINDOW {
            return None;
        }
        self.reset();
        // In-place radix-2 FFT; the input was written in bit-reversed order.
        let mut width = 2;
        while width <= WINDOW {
            let half = width / 2;
            for block in self.bins.chunks_exact_mut(width) {
                for i in 0..half {
                    let (cos, sin) = self.twiddle[i * WINDOW / width];
                    let (re, im) = block[i + half];
                    let a = block[i];
                    let b = (re * cos - im * sin, re * sin + im * cos);
                    block[i] = (a.0 + b.0, a.1 + b.1);
                    block[i + half] = (a.0 - b.0, a.1 - b.1);
                }
            }
            width *= 2;
        }
        Some(Bands(self.ranges.map(|(lo, hi)| {
            let peak = self.bins[lo..hi]
                .iter()
                .map(|&(re, im)| re * re + im * im)
                .fold(0., f32::max);
            let amplitude = peak.sqrt() * (4. / WINDOW as f32);
            // -60 dBFS is empty; full scale is 100. No raw bins leave this module.
            ((20. * amplitude.log10() + 60.) * (100. / 60.))
                .clamp(0., 100.)
                .round() as u8
        })))
    }
}
