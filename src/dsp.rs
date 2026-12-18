//! Pure-Rust DSP primitives for ambient synthesis.

use core::f64::consts::TAU;

/// Deterministic PRNG for subtle space-air texture (no OS randomness).
#[derive(Debug, Clone)]
pub struct Xorshift64 {
    state: u64,
}

impl Xorshift64 {
    /// Creates a generator from a non-zero seed.
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    /// Returns a deterministic sample in `[-1.0, 1.0]`.
    pub fn next_bipolar(&mut self) -> f64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        // Use top 32 bits mapped into [-1.0, 1.0] without `as` conversions.
        let top = u32::try_from(x >> 32).unwrap_or(0);
        let normalized = f64::from(top) / f64::from(u32::MAX);
        normalized * 2.0 - 1.0
    }
}

/// Clamps a value into `[0.0, 1.0]`, treating non-finite inputs as `0.0`.
pub fn clamp01(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Linearly interpolates between `a` and `b` by `t` in `[0.0, 1.0]`.
pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Converts a MIDI note number to frequency in Hz (A4 = 69 = 440 Hz).
pub fn midi_to_hz(midi: f64) -> f64 {
    440.0 * ((midi - 69.0) / 12.0).exp2()
}

/// Advances a `[0.0, 1.0)` phase accumulator by `freq_hz / sample_rate`.
pub fn advance_phase(phase: &mut f64, freq_hz: f64, sample_rate: f64) -> f64 {
    let current = *phase;
    let next = current + freq_hz / sample_rate;
    *phase = next - next.floor();
    current
}

/// Soft triangle wave in `[-1.0, 1.0]` from `[0.0, 1.0)` phase.
pub fn triangle(phase: f64) -> f64 {
    let p = phase - phase.floor();
    if p < 0.5 {
        4.0 * p - 1.0
    } else {
        3.0 - 4.0 * p
    }
}

/// Warm band-softened sawtooth-like wave in `[-1.0, 1.0]` (fundamental + 2nd + 3rd).
pub fn warm_saw(phase: f64) -> f64 {
    let w1 = (phase * TAU).sin();
    let w2 = (phase * 2.0 * TAU).sin() * 0.45;
    let w3 = (phase * 3.0 * TAU).sin() * 0.22;
    let w4 = (phase * 4.0 * TAU).sin() * 0.10;
    (w1 + w2 + w3 + w4) * 0.62
}

/// Two-pole Chamberlin state-variable low-pass filter.
#[derive(Debug, Clone, Default)]
pub struct SvfLowpass {
    low: f64,
    band: f64,
}

impl SvfLowpass {
    /// Processes one sample at `cutoff_hz` and `resonance` (`0.0..0.9`).
    pub fn process(&mut self, input: f64, cutoff_hz: f64, resonance: f64, sample_rate: f64) -> f64 {
        let clamped_hz = cutoff_hz.clamp(20.0, sample_rate * 0.42);
        let f = 2.0 * (core::f64::consts::PI * clamped_hz / sample_rate).sin();
        let q = (1.0 - resonance.clamp(0.0, 0.9)).max(0.1);
        let high = input - self.low - q * self.band;
        self.band += f * high;
        self.low += f * self.band;
        self.low
    }
}

/// One-pole DC-blocking high-pass filter.
#[derive(Debug, Clone, Default)]
pub struct DcBlocker {
    prev_in: f64,
    prev_out: f64,
}

impl DcBlocker {
    /// Removes sub-20 Hz DC offset.
    pub fn process(&mut self, input: f64) -> f64 {
        let out = input - self.prev_in + 0.996 * self.prev_out;
        self.prev_in = input;
        self.prev_out = out;
        out
    }
}

/// Fixed-capacity ring-buffer delay line without unchecked indexing.
#[derive(Debug, Clone)]
pub struct DelayLine {
    buffer: Vec<f64>,
    write_pos: usize,
}

impl DelayLine {
    /// Allocates a zeroed delay line of `len` frames (minimum 1).
    pub fn new(len: usize) -> Self {
        let size = len.max(1);
        Self {
            buffer: vec![0.0; size],
            write_pos: 0,
        }
    }

    /// Reads the delayed sample at `delay_frames` behind the write head.
    pub fn read(&self, delay_frames: usize) -> f64 {
        let len = self.buffer.len();
        let offset = delay_frames.min(len.saturating_sub(1));
        let idx = (self.write_pos + len - offset) % len;
        self.buffer.get(idx).copied().unwrap_or(0.0)
    }

    /// Writes `sample` at the current head and advances.
    pub fn write(&mut self, sample: f64) {
        if let Some(slot) = self.buffer.get_mut(self.write_pos) {
            *slot = sample;
        }
        let len = self.buffer.len();
        self.write_pos = (self.write_pos + 1) % len;
    }
}

/// Damped Schroeder comb filter for lush reverb tails.
#[derive(Debug, Clone)]
pub struct CombFilter {
    delay: DelayLine,
    filter_store: f64,
}

impl CombFilter {
    /// Creates a comb filter with `len` frames.
    pub fn new(len: usize) -> Self {
        Self {
            delay: DelayLine::new(len),
            filter_store: 0.0,
        }
    }

    /// Processes one sample with `feedback` and high-frequency `damp`.
    pub fn process(&mut self, input: f64, feedback: f64, damp: f64) -> f64 {
        let len = self.delay.buffer.len().saturating_sub(1);
        let output = self.delay.read(len);
        self.filter_store = output * (1.0 - damp) + self.filter_store * damp;
        self.delay.write(input + self.filter_store * feedback);
        output
    }
}

/// Schroeder allpass diffuser.
#[derive(Debug, Clone)]
pub struct AllpassFilter {
    delay: DelayLine,
}

impl AllpassFilter {
    /// Creates an allpass filter with `len` frames.
    pub fn new(len: usize) -> Self {
        Self {
            delay: DelayLine::new(len),
        }
    }

    /// Processes one sample with diffusion coefficient `0.5`.
    pub fn process(&mut self, input: f64) -> f64 {
        let len = self.delay.buffer.len().saturating_sub(1);
        let delayed = self.delay.read(len);
        let output = -input + delayed;
        self.delay.write(input + delayed * 0.5);
        output
    }
}
