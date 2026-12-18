#![forbid(unsafe_code)]
//! Programmatic bass-heavy, spaced-out ambient synthesizer.
//!
//! Designed for continuous background playback and live parameter modulation
//! (intensity, bass weight, space, brightness, tension, tempo, root).

pub mod dsp;
pub mod jam;
pub mod track;
pub mod wav;

use core::f64::consts::TAU;

use dsp::{
    AllpassFilter, CombFilter, DcBlocker, DelayLine, SvfLowpass, Xorshift64, advance_phase,
    clamp01, lerp, midi_to_hz, triangle, warm_saw,
};
use wav::{StereoFrame, encode_stereo_wav};

/// Live-modulatable musical and synthesis parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AmbientParams {
    /// Tempo in beats per minute (`40.0..=120.0`).
    pub bpm: f64,
    /// Root MIDI note for the bass/harmony (`24..=48`, default `38` = D2).
    pub root_midi: u8,
    /// Overall energy: drives Reese filter depth and cosmic pluck density (`0.0..=1.0`).
    pub intensity: f64,
    /// Sub-bass and mid-bass prominence (`0.0..=1.0`).
    pub bass_weight: f64,
    /// Ping-pong dub delay feedback and reverb wet mix (`0.0..=1.0`).
    pub space: f64,
    /// Global harmonic/filter brightness ceiling (`0.0..=1.0`).
    pub brightness: f64,
    /// Harmonic tension: shifts color and filter resonance (`0.0..=1.0`).
    pub tension: f64,
    /// Master output level before soft limiting (`0.0..=1.0`).
    pub master_gain: f64,
}

impl Default for AmbientParams {
    fn default() -> Self {
        Self {
            bpm: 64.0,
            root_midi: 38, // D2 (sub at D1 = 36.71 Hz)
            intensity: 0.65,
            bass_weight: 0.85,
            space: 0.80,
            brightness: 0.35,
            tension: 0.25,
            master_gain: 0.78,
        }
    }
}

impl AmbientParams {
    /// Returns a clamped, finite copy safe for DSP use.
    #[must_use]
    pub fn sanitized(self) -> Self {
        Self {
            bpm: if self.bpm.is_finite() {
                self.bpm.clamp(40.0, 120.0)
            } else {
                64.0
            },
            root_midi: self.root_midi.clamp(24, 48),
            intensity: clamp01(self.intensity),
            bass_weight: clamp01(self.bass_weight),
            space: clamp01(self.space),
            brightness: clamp01(self.brightness),
            tension: clamp01(self.tension),
            master_gain: clamp01(self.master_gain),
        }
    }
}

/// Stateful, phase-continuous ambient synthesizer engine.
#[derive(Debug, Clone)]
pub struct AmbientEngine {
    sample_rate: f64,
    sample_rate_u32: u32,
    target: AmbientParams,
    current: AmbientParams,

    // Transport & harmonic clock
    beat_pos: f64,
    last_step: i64,

    // Sub & Reese bass oscillators
    sub_phase: f64,
    sub_freq_hz: f64,
    reese_phase_a: f64,
    reese_phase_b: f64,
    reese_filter: SvfLowpass,
    bass_lfo_phase: f64,

    // 4-voice spaced-out pad
    pad_phases_a: [f64; 4],
    pad_phases_b: [f64; 4],
    pad_filter_l: SvfLowpass,
    pad_filter_r: SvfLowpass,
    pad_lfo_phase: f64,

    // Cosmic FM bell pluck
    pluck_carrier_phase: f64,
    pluck_mod_phase: f64,
    pluck_freq_hz: f64,
    pluck_env: f64,
    pluck_pan: f64,

    // Air texture
    rng: Xorshift64,
    air_filter: SvfLowpass,

    // Stereo ping-pong dub delay
    delay_l: DelayLine,
    delay_r: DelayLine,
    delay_damp_l: f64,
    delay_damp_r: f64,

    // Stereo Schroeder reverb (4 parallel combs + 2 allpasses per channel)
    combs_l: [CombFilter; 4],
    combs_r: [CombFilter; 4],
    allpasses_l: [AllpassFilter; 2],
    allpasses_r: [AllpassFilter; 2],

    // Master DC blockers
    dc_l: DcBlocker,
    dc_r: DcBlocker,
}

impl AmbientEngine {
    /// Creates a new synthesizer engine at `sample_rate` Hz (clamped to `>= 8000`).
    pub fn new(sample_rate: u32, params: AmbientParams) -> Self {
        let safe_sr_u32 = sample_rate.max(8_000);
        let sr = f64::from(safe_sr_u32);
        let sanitized = params.sanitized();
        let initial_sub_hz = midi_to_hz(f64::from(sanitized.root_midi) - 12.0);
        let scale = sr / 44_100.0;

        Self {
            sample_rate: sr,
            sample_rate_u32: safe_sr_u32,
            target: sanitized,
            current: sanitized,
            beat_pos: 0.0,
            last_step: -1,
            sub_phase: 0.0,
            sub_freq_hz: initial_sub_hz,
            reese_phase_a: 0.0,
            reese_phase_b: 0.25,
            reese_filter: SvfLowpass::default(),
            bass_lfo_phase: 0.0,
            pad_phases_a: [0.0, 0.17, 0.41, 0.73],
            pad_phases_b: [0.11, 0.37, 0.61, 0.89],
            pad_filter_l: SvfLowpass::default(),
            pad_filter_r: SvfLowpass::default(),
            pad_lfo_phase: 0.0,
            pluck_carrier_phase: 0.0,
            pluck_mod_phase: 0.0,
            pluck_freq_hz: 440.0,
            pluck_env: 0.0,
            pluck_pan: 0.5,
            rng: Xorshift64::new(0xD35C_A3B1_E770_0001),
            air_filter: SvfLowpass::default(),
            delay_l: DelayLine::new(scale_len(44_100, scale)),
            delay_r: DelayLine::new(scale_len(44_100, scale)),
            delay_damp_l: 0.0,
            delay_damp_r: 0.0,
            combs_l: [
                CombFilter::new(scale_len(1557, scale)),
                CombFilter::new(scale_len(1617, scale)),
                CombFilter::new(scale_len(1491, scale)),
                CombFilter::new(scale_len(1422, scale)),
            ],
            combs_r: [
                CombFilter::new(scale_len(1580, scale)),
                CombFilter::new(scale_len(1640, scale)),
                CombFilter::new(scale_len(1514, scale)),
                CombFilter::new(scale_len(1445, scale)),
            ],
            allpasses_l: [
                AllpassFilter::new(scale_len(225, scale)),
                AllpassFilter::new(scale_len(556, scale)),
            ],
            allpasses_r: [
                AllpassFilter::new(scale_len(248, scale)),
                AllpassFilter::new(scale_len(579, scale)),
            ],
            dc_l: DcBlocker::default(),
            dc_r: DcBlocker::default(),
        }
    }

    /// Updates target parameters; the engine glides smoothly without clicks.
    pub fn set_params(&mut self, params: AmbientParams) {
        self.target = params.sanitized();
    }

    /// Returns the current target parameters.
    pub fn params(&self) -> AmbientParams {
        self.target
    }

    /// Renders `frame_count` stereo frames continuously from the current state.
    pub fn render_frames(&mut self, frame_count: usize) -> Vec<StereoFrame> {
        let mut frames = Vec::with_capacity(frame_count);
        for _ in 0..frame_count {
            frames.push(self.step_frame());
        }
        frames
    }

    /// Renders `frame_count` stereo frames and encodes them as a 16-bit PCM WAV.
    pub fn render_wav(&mut self, frame_count: usize) -> Vec<u8> {
        let frames = self.render_frames(frame_count);
        encode_stereo_wav(&frames, self.sample_rate_u32)
    }

    /// Advances the synthesizer by one stereo sample frame.
    pub fn step_frame(&mut self) -> StereoFrame {
        self.smooth_params();

        let beats_per_sec = self.current.bpm / 60.0;
        self.beat_pos += beats_per_sec / self.sample_rate;
        let bar_idx = bar_index_from_beats(self.beat_pos);
        let beat_in_bar = self.beat_pos.rem_euclid(4.0);

        // Trigger sparse cosmic bell plucks on 16th-note grid.
        let step_index = step_index_from_beats(self.beat_pos * 4.0);
        if step_index != self.last_step {
            self.last_step = step_index;
            self.maybe_trigger_pluck(step_index, bar_idx);
        }

        let (bass_offset, pad_offsets) = chord_for_bar(bar_idx, self.current.tension);
        let root_base = f64::from(self.current.root_midi);

        let sub_and_reese = self.render_bass(root_base + bass_offset, beat_in_bar);
        let (pad_l, pad_r) = self.render_pad(root_base, &pad_offsets, beat_in_bar);
        let (pluck_l, pluck_r) = self.render_pluck();
        let air = self.render_air();

        // Dry mix + FX sends
        let dry_l = sub_and_reese + pad_l + pluck_l * 0.55 + air;
        let dry_r = sub_and_reese + pad_r + pluck_r * 0.55 + air;

        let fx_send_l = pad_l * 0.35 + pluck_l * 0.85;
        let fx_send_r = pad_r * 0.35 + pluck_r * 0.85;
        let (delay_out_l, delay_out_r) = self.process_delay(fx_send_l, fx_send_r, beats_per_sec);

        let rev_in_l = pad_l * 0.40 + pluck_l * 0.65 + delay_out_l * 0.65;
        let rev_in_r = pad_r * 0.40 + pluck_r * 0.65 + delay_out_r * 0.65;
        let (rev_l, rev_r) = self.process_reverb(rev_in_l, rev_in_r);

        let space = self.current.space;
        let wet_gain = lerp(0.18, 0.72, space);
        let mix_l = dry_l + delay_out_l * wet_gain * 0.65 + rev_l * wet_gain;
        let mix_r = dry_r + delay_out_r * wet_gain * 0.65 + rev_r * wet_gain;

        let gain = self.current.master_gain * 0.85;
        let out_l = self.dc_l.process(mix_l * gain).tanh();
        let out_r = self.dc_r.process(mix_r * gain).tanh();

        StereoFrame {
            left: out_l,
            right: out_r,
        }
    }

    fn smooth_params(&mut self) {
        let slew = 0.0004;
        self.current.bpm = lerp(self.current.bpm, self.target.bpm, slew);
        self.current.root_midi = self.target.root_midi;
        self.current.intensity = lerp(self.current.intensity, self.target.intensity, slew);
        self.current.bass_weight = lerp(self.current.bass_weight, self.target.bass_weight, slew);
        self.current.space = lerp(self.current.space, self.target.space, slew);
        self.current.brightness = lerp(self.current.brightness, self.target.brightness, slew);
        self.current.tension = lerp(self.current.tension, self.target.tension, slew);
        self.current.master_gain = lerp(self.current.master_gain, self.target.master_gain, slew);
    }

    fn render_bass(&mut self, bass_midi: f64, beat_in_bar: f64) -> f64 {
        let target_sub_hz = midi_to_hz(bass_midi - 12.0);
        self.sub_freq_hz = lerp(self.sub_freq_hz, target_sub_hz, 0.0012);

        let sub_p = advance_phase(&mut self.sub_phase, self.sub_freq_hz, self.sample_rate);
        let sub_pure = (sub_p * TAU).sin();
        let sub_warm = (sub_pure * 1.35).tanh();

        // Slow LFO sweeps the Reese filter & subtle breath.
        let lfo_p = advance_phase(&mut self.bass_lfo_phase, 0.075, self.sample_rate);
        let lfo = 0.5 + 0.5 * (lfo_p * TAU).sin();

        // Half-note / bar breathing pulse for the mid-bass Reese.
        let pulse_phase = (beat_in_bar * 0.5).fract();
        let pulse_env = 0.45 + 0.55 * (1.0 - pulse_phase).powf(1.6);

        let reese_hz = self.sub_freq_hz * 2.0;
        let detune = 1.0044; // ~7.6 cents
        let pa = advance_phase(&mut self.reese_phase_a, reese_hz / detune, self.sample_rate);
        let pb = advance_phase(&mut self.reese_phase_b, reese_hz * detune, self.sample_rate);
        let reese_raw = f64::midpoint(warm_saw(pa), warm_saw(pb));

        let cutoff = lerp(85.0, 440.0, lfo * (0.45 + 0.55 * self.current.brightness))
            * (0.7 + 0.4 * self.current.intensity);
        let resonance = lerp(0.18, 0.48, self.current.tension);
        let reese_filt = self
            .reese_filter
            .process(reese_raw, cutoff, resonance, self.sample_rate);

        let weight = lerp(0.35, 1.0, self.current.bass_weight);
        let sub_level = 0.56 * weight;
        let reese_level = 0.34 * weight * pulse_env * (0.5 + 0.5 * self.current.intensity);
        sub_warm * sub_level + reese_filt * reese_level
    }

    fn render_pad(&mut self, root_base: f64, offsets: &[f64; 4], beat_in_bar: f64) -> (f64, f64) {
        let lfo_p = advance_phase(&mut self.pad_lfo_phase, 0.041, self.sample_rate);
        let pan_sweep = (lfo_p * TAU).sin();
        let breath = 0.65 + 0.35 * ((beat_in_bar / 4.0) * TAU - core::f64::consts::FRAC_PI_2).sin();

        let mut sum_l = 0.0;
        let mut sum_r = 0.0;
        for idx in 0..4 {
            let offset = offsets.get(idx).copied().unwrap_or(0.0);
            let freq = midi_to_hz(root_base + 12.0 + offset);
            let detune = 1.0 + (f64::from(u8::try_from(idx).unwrap_or(0)) - 1.5) * 0.0022;

            let pa = self
                .pad_phases_a
                .get_mut(idx)
                .map_or(0.0, |p| advance_phase(p, freq / detune, self.sample_rate));
            let pb = self
                .pad_phases_b
                .get_mut(idx)
                .map_or(0.0, |p| advance_phase(p, freq * detune, self.sample_rate));

            let voice = (triangle(pa) * 0.55 + (pb * TAU).sin() * 0.45) * 0.25;
            let voice_pan = ((f64::from(u8::try_from(idx).unwrap_or(0)) - 1.5) * 0.28
                + pan_sweep * 0.35)
                .clamp(-0.9, 0.9);
            let gain_l = 0.5 * (1.0 - voice_pan);
            let gain_r = f64::midpoint(1.0, voice_pan);
            sum_l += voice * gain_l;
            sum_r += voice * gain_r;
        }

        let cutoff =
            lerp(260.0, 1_650.0, self.current.brightness) * (0.75 + 0.25 * (0.5 + 0.5 * pan_sweep));
        let res = lerp(0.08, 0.28, self.current.tension);
        let filt_l = self
            .pad_filter_l
            .process(sum_l, cutoff, res, self.sample_rate);
        let filt_r = self
            .pad_filter_r
            .process(sum_r, cutoff, res, self.sample_rate);

        let level = 0.52 * breath;
        (filt_l * level, filt_r * level)
    }

    fn maybe_trigger_pluck(&mut self, step: i64, bar_idx: usize) {
        const PENTATONIC: [f64; 6] = [12.0, 15.0, 17.0, 19.0, 22.0, 26.0];
        // Sparse Euclidean-like pattern over 16th steps.
        let step_u64 = u64::try_from(step.rem_euclid(16)).unwrap_or(0);
        let gate_active = matches!(step_u64, 0 | 3 | 6 | 10 | 14);
        if !gate_active {
            return;
        }
        // Higher intensity opens more steps; low intensity keeps only sparse accents.
        let threshold = if step_u64 == 0 || step_u64 == 10 {
            0.15
        } else {
            0.48
        };
        if self.current.intensity < threshold {
            return;
        }

        let pick =
            usize::try_from((step_u64 + u64::try_from(bar_idx).unwrap_or(0) * 3) % 6).unwrap_or(0);
        let interval = PENTATONIC.get(pick).copied().unwrap_or(12.0);
        self.pluck_freq_hz = midi_to_hz(f64::from(self.current.root_midi) + 12.0 + interval);
        self.pluck_env = 1.0;
        self.pluck_pan = if step_u64 % 2 == 0 { 0.28 } else { 0.72 };
    }

    fn render_pluck(&mut self) -> (f64, f64) {
        if self.pluck_env < 0.0002 {
            self.pluck_env = 0.0;
            return (0.0, 0.0);
        }
        let decay = (-3.2 / self.sample_rate).exp();
        self.pluck_env *= decay;

        let mod_p = advance_phase(
            &mut self.pluck_mod_phase,
            self.pluck_freq_hz * 2.0,
            self.sample_rate,
        );
        let fm_index = (0.35 + 1.25 * self.current.brightness) * self.pluck_env;
        let mod_sig = (mod_p * TAU).sin() * fm_index;

        let car_p = advance_phase(
            &mut self.pluck_carrier_phase,
            self.pluck_freq_hz,
            self.sample_rate,
        );
        let sig = ((car_p * TAU + mod_sig).sin()) * self.pluck_env * 0.22;
        (sig * (1.0 - self.pluck_pan), sig * self.pluck_pan)
    }

    fn render_air(&mut self) -> f64 {
        let noise = self.rng.next_bipolar();
        let cutoff = lerp(180.0, 520.0, self.current.brightness);
        self.air_filter
            .process(noise, cutoff, 0.1, self.sample_rate)
            * 0.012
    }

    fn process_delay(&mut self, in_l: f64, in_r: f64, beats_per_sec: f64) -> (f64, f64) {
        // Dotted-eighth left, quarter-note right for wide dub stereo bounce.
        let frames_l = delay_frames(0.75 / beats_per_sec, self.sample_rate, 44_099);
        let frames_r = delay_frames(1.00 / beats_per_sec, self.sample_rate, 44_099);

        let tap_l = self.delay_l.read(frames_l);
        let tap_r = self.delay_r.read(frames_r);

        self.delay_damp_l = lerp(tap_l, self.delay_damp_l, 0.55);
        self.delay_damp_r = lerp(tap_r, self.delay_damp_r, 0.55);

        let feedback = lerp(0.28, 0.68, self.current.space);
        self.delay_l.write(in_l + self.delay_damp_r * feedback);
        self.delay_r.write(in_r + self.delay_damp_l * feedback);

        (tap_l, tap_r)
    }

    fn process_reverb(&mut self, in_l: f64, in_r: f64) -> (f64, f64) {
        let feedback = lerp(0.72, 0.89, self.current.space);
        let damp = lerp(0.45, 0.18, self.current.brightness);

        let mut acc_l = 0.0;
        for comb in &mut self.combs_l {
            acc_l += comb.process(in_l * 0.25, feedback, damp);
        }
        let mut acc_r = 0.0;
        for comb in &mut self.combs_r {
            acc_r += comb.process(in_r * 0.25, feedback, damp);
        }

        for ap in &mut self.allpasses_l {
            acc_l = ap.process(acc_l);
        }
        for ap in &mut self.allpasses_r {
            acc_r = ap.process(acc_r);
        }
        (acc_l * 0.45, acc_r * 0.45)
    }
}

fn chord_for_bar(bar_idx: usize, tension: f64) -> (f64, [f64; 4]) {
    match bar_idx % 4 {
        0 => (0.0, [0.0, 7.0, 10.0, 14.0]), // Dm9
        1 => (3.0, [3.0, 7.0, 10.0, 14.0]), // Fmaj9/Eb-ish color over F1
        2 => (5.0, [0.0, 3.0, 7.0, 10.0]),  // Gm7/9
        _ => {
            let third_or_phrygian = if tension > 0.55 { 8.0 } else { 9.0 };
            (7.0, [2.0, 5.0, third_or_phrygian, 12.0]) // Am11 / Phrygian pull
        }
    }
}

fn scale_len(base: usize, scale: f64) -> usize {
    let scaled = (f64::from(u32::try_from(base).unwrap_or(1)) * scale).round();
    let mut out = 1_usize;
    let clamped = scaled.clamp(1.0, 262_144.0);
    let mut acc = 0_u32;
    for bit in (0_u8..18_u8).rev() {
        let step = f64::from(1_u32 << bit);
        if f64::from(acc) + step <= clamped {
            acc += 1_u32 << bit;
        }
    }
    if let Ok(val) = usize::try_from(acc) {
        out = val.max(1);
    }
    out
}

fn delay_frames(seconds: f64, sample_rate: f64, max_frames: usize) -> usize {
    let target = (seconds * sample_rate).round().clamp(1.0, 262_144.0);
    let mut acc = 0_u32;
    for bit in (0_u8..18_u8).rev() {
        let step = f64::from(1_u32 << bit);
        if f64::from(acc) + step <= target {
            acc += 1_u32 << bit;
        }
    }
    usize::try_from(acc).unwrap_or(1).min(max_frames).max(1)
}

fn bar_index_from_beats(beats: f64) -> usize {
    let bars = (beats / 4.0).floor().max(0.0);
    let mut acc = 0_u32;
    let clamped = bars.min(65_535.0);
    for bit in (0_u8..16_u8).rev() {
        let step = f64::from(1_u32 << bit);
        if f64::from(acc) + step <= clamped {
            acc += 1_u32 << bit;
        }
    }
    usize::try_from(acc).unwrap_or(0)
}

fn step_index_from_beats(quarter_beats: f64) -> i64 {
    let floored = quarter_beats.floor().clamp(0.0, 1_048_575.0);
    let mut acc = 0_i64;
    for bit in (0_u8..20_u8).rev() {
        let step = f64::from(1_u32 << bit);
        if f64::from(u32::try_from(acc).unwrap_or(0)) + step <= floored {
            acc += i64::from(1_u32 << bit);
        }
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_deterministic_bounded_wav() {
        let mut a = AmbientEngine::new(44_100, AmbientParams::default());
        let mut b = AmbientEngine::new(44_100, AmbientParams::default());

        let wav_a = a.render_wav(4_410);
        let wav_b = b.render_wav(4_410);

        assert_eq!(wav_a, wav_b);
        assert_eq!(wav_a.len(), 44 + 4_410 * 4);
        assert_eq!(wav_a.get(0..4), Some(b"RIFF".as_slice()));
        assert_eq!(wav_a.get(8..12), Some(b"WAVE".as_slice()));
    }

    #[test]
    fn frames_stay_bounded_and_non_silent_across_param_changes() {
        let mut engine = AmbientEngine::new(44_100, AmbientParams::default());
        let first = engine.render_frames(22_050);

        let mut max_abs = 0.0_f64;
        for frame in &first {
            assert!(frame.left.is_finite() && frame.right.is_finite());
            assert!(frame.left.abs() <= 1.0 && frame.right.abs() <= 1.0);
            max_abs = max_abs.max(frame.left.abs()).max(frame.right.abs());
        }
        assert!(max_abs > 0.05, "expected audible output, got {max_abs}");

        engine.set_params(AmbientParams {
            intensity: 0.95,
            tension: 0.85,
            brightness: 0.70,
            ..AmbientParams::default()
        });
        let second = engine.render_frames(22_050);
        for frame in &second {
            assert!(frame.left.is_finite() && frame.right.is_finite());
            assert!(frame.left.abs() <= 1.0 && frame.right.abs() <= 1.0);
        }
    }
}
