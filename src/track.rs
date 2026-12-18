//! Polyphonic multi-patch `TrackSpec` renderer for `studio.synth@1`.

use core::f64::consts::TAU;

use super::dsp::{
    AllpassFilter, CombFilter, DcBlocker, DelayLine, SvfLowpass, Xorshift64, advance_phase, lerp,
    midi_to_hz, triangle, warm_saw,
};
use super::wav::{StereoFrame, encode_stereo_wav};

/// Waveform selection matching `studio.synth@1.OscillatorPatch.waveform`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waveform {
    /// Pure sine (`0`).
    Sine,
    /// Soft triangle (`1`).
    Triangle,
    /// Band-softened sawtooth (`2`).
    WarmSaw,
    /// Soft square/pulse (`3`).
    Pulse,
    /// 2-operator FM bell (`4`).
    FmBell,
    /// Detuned sub + Reese bass (`5`).
    SubReese,
    /// Procedural analog-style kick (`6`).
    Kick,
    /// Procedural snare / clap (`7`).
    Snare,
    /// Procedural closed/dub hi-hat (`8`).
    Hat,
    /// Procedural FM rim / percussive click (`9`).
    Rim,
}

impl Waveform {
    /// Maps a `u64` waveform ID (`0..=9`) to a `Waveform`.
    pub fn from_id(id: u64) -> Self {
        match id {
            1 => Self::Triangle,
            2 => Self::WarmSaw,
            3 => Self::Pulse,
            4 => Self::FmBell,
            5 => Self::SubReese,
            6 => Self::Kick,
            7 => Self::Snare,
            8 => Self::Hat,
            9 => Self::Rim,
            _ => Self::Sine,
        }
    }
}

/// Synth patch matching `studio.synth@1.OscillatorPatch`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OscillatorPatch {
    /// Waveform ID (`0..=5`).
    pub waveform: Waveform,
    /// Detune spread in cents.
    pub detune_cents: f64,
    /// Low-pass cutoff in Hz.
    pub cutoff_hz: f64,
    /// Filter resonance (`0..=900` milli-units).
    pub resonance: f64,
    /// Attack time in ms.
    pub attack_ms: f64,
    /// Decay time in ms.
    pub decay_ms: f64,
    /// Sustain level (`0.0..=1.0`).
    pub sustain: f64,
    /// Release time in ms.
    pub release_ms: f64,
}

/// Note event matching `studio.synth@1.NoteEvent`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteEvent {
    /// Patch index (`0..patches.len()`).
    pub channel: usize,
    /// MIDI note (`0..=127`).
    pub midi: u8,
    /// Start time in ticks.
    pub start_tick: u64,
    /// Duration in ticks.
    pub duration_ticks: u64,
    /// Velocity (`0.0..=1.0`).
    pub velocity: f64,
}

/// Stereo delay configuration matching `studio.synth@1.DelaySpec`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DelaySpec {
    /// Left delay time in ms.
    pub left_ms: f64,
    /// Right delay time in ms.
    pub right_ms: f64,
    /// Cross-feedback (`0.0..=0.9`).
    pub feedback: f64,
    /// High-frequency damping (`0.0..=0.95`).
    pub damp: f64,
    /// Wet mix (`0.0..=1.0`).
    pub mix: f64,
}

/// Stereo reverb configuration matching `studio.synth@1.ReverbSpec`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReverbSpec {
    /// Room size (`0.0..=1.0`).
    pub room_size: f64,
    /// High-frequency damping (`0.0..=0.95`).
    pub damp: f64,
    /// Wet mix (`0.0..=1.0`).
    pub mix: f64,
}

/// Full track specification matching `studio.synth@1.TrackSpec`.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackSpec {
    /// Tempo in BPM.
    pub bpm: f64,
    /// Ticks per quarter-note beat.
    pub ticks_per_beat: u64,
    /// Synth patches.
    pub patches: Vec<OscillatorPatch>,
    /// Note events.
    pub notes: Vec<NoteEvent>,
    /// Stereo ping-pong delay.
    pub delay: DelaySpec,
    /// Stereo Schroeder reverb.
    pub reverb: ReverbSpec,
}

#[derive(Debug, Clone)]
struct ActiveVoice {
    channel: usize,
    patch: OscillatorPatch,
    freq_hz: f64,
    velocity: f64,
    phase_a: f64,
    phase_b: f64,
    rng: Xorshift64,
    filter: SvfLowpass,
    start_sec: f64,
    end_sec: f64,
    pan: f64,
}

/// Renders a `TrackSpec` to 16-bit stereo PCM WAV bytes at `sample_rate` Hz.
pub fn render_track_wav(spec: &TrackSpec, sample_rate: u32) -> Vec<u8> {
    let frames = render_track_frames(spec, sample_rate);
    encode_stereo_wav(&frames, sample_rate.max(8_000))
}

/// Renders a `TrackSpec` to stereo `f64` frames at `sample_rate` Hz.
pub fn render_track_frames(spec: &TrackSpec, sample_rate: u32) -> Vec<StereoFrame> {
    let sr_u32 = sample_rate.max(8_000);
    let sr = f64::from(sr_u32);
    let bpm = if spec.bpm.is_finite() {
        spec.bpm.clamp(30.0, 240.0)
    } else {
        72.0
    };
    let tpb = f64::from(u32::try_from(spec.ticks_per_beat.max(1)).unwrap_or(4));
    let sec_per_tick = 60.0 / (bpm * tpb);

    let (mut voices, max_end_sec) = build_voices(spec, sec_per_tick);
    let frame_count = frames_from_seconds(max_end_sec, sr);
    let mut fx = TrackEffects::new(spec, sr_u32, sr);

    let mut out = Vec::with_capacity(frame_count);
    for frame_idx in 0..frame_count {
        let t = f64::from(u32::try_from(frame_idx).unwrap_or(0)) / sr;
        let (dry_l, dry_r) = mix_voices(&mut voices, t, sr);
        out.push(fx.process(dry_l, dry_r, spec));
    }
    out
}

fn build_voices(spec: &TrackSpec, sec_per_tick: f64) -> (Vec<ActiveVoice>, f64) {
    let default_patch = OscillatorPatch {
        waveform: Waveform::Triangle,
        detune_cents: 6.0,
        cutoff_hz: 1_200.0,
        resonance: 0.2,
        attack_ms: 20.0,
        decay_ms: 250.0,
        sustain: 0.7,
        release_ms: 500.0,
    };

    let mut max_end_sec = 2.0_f64;
    let mut voices: Vec<ActiveVoice> = Vec::with_capacity(spec.notes.len());
    for (idx, note) in spec.notes.iter().enumerate() {
        let patch = spec
            .patches
            .get(note.channel)
            .copied()
            .unwrap_or(default_patch);
        let start_tick = f64::from(u32::try_from(note.start_tick).unwrap_or(0));
        let dur_tick = f64::from(u32::try_from(note.duration_ticks.max(1)).unwrap_or(1));
        let start_sec = start_tick * sec_per_tick;
        let end_sec = start_sec + dur_tick * sec_per_tick;
        let tail_sec = patch.release_ms.clamp(10.0, 5_000.0) / 1_000.0;
        max_end_sec = max_end_sec.max(end_sec + tail_sec + 1.5);
        let pan = if idx % 3 == 0 {
            0.5
        } else if idx % 2 == 0 {
            0.35
        } else {
            0.65
        };
        voices.push(ActiveVoice {
            channel: note.channel,
            patch,
            freq_hz: midi_to_hz(f64::from(note.midi.min(127))),
            velocity: note.velocity.clamp(0.0, 1.0),
            phase_a: 0.0,
            phase_b: 0.19,
            rng: Xorshift64::new(
                0xA3B1_E770_0001_u64.wrapping_add(u64::try_from(idx).unwrap_or(0)),
            ),
            filter: SvfLowpass::default(),
            start_sec,
            end_sec,
            pan,
        });
    }
    (voices, max_end_sec)
}

fn mix_voices(voices: &mut [ActiveVoice], t: f64, sr: f64) -> (f64, f64) {
    let mut dry_l = 0.0_f64;
    let mut dry_r = 0.0_f64;
    for v in voices {
        let rel_sec = v.patch.release_ms.clamp(10.0, 5_000.0) / 1_000.0;
        if t < v.start_sec || t > v.end_sec + rel_sec {
            continue;
        }
        let env = adsr_env(t, v.start_sec, v.end_sec, &v.patch);
        if env <= 0.0001 {
            continue;
        }
        let raw = sample_voice(v, sr, env, (t - v.start_sec).max(0.0));
        let filt = v.filter.process(
            raw,
            v.patch.cutoff_hz,
            v.patch.resonance.clamp(0.0, 0.9),
            sr,
        );
        let amp = filt * env * v.velocity * 0.28;
        dry_l += amp * (1.0 - v.pan);
        dry_r += amp * v.pan;
    }
    (dry_l, dry_r)
}

/// The mixer retains phase, filters and effect tails between live bars.
#[derive(Debug, Clone, Default)]
pub(crate) struct LiveMixer {
    voices: Vec<ActiveVoice>,
    effects: Option<(u32, DelaySpec, TrackEffects)>,
}

impl LiveMixer {
    pub(crate) fn silence(&mut self, channel: usize) {
        self.voices.retain(|voice| voice.channel != channel);
    }

    pub(crate) fn bar(&mut self, spec: &TrackSpec, rate: u32) -> Vec<StereoFrame> {
        let sr = f64::from(rate);
        let beat = 60.0 / spec.bpm.clamp(30.0, 240.0);
        let ticks = f64::from(u32::try_from(spec.ticks_per_beat.max(1)).unwrap_or(4));
        let count = frames_from_seconds(beat * 4.0, sr);
        let (new_voices, _) = build_voices(spec, beat / ticks);
        self.voices.extend(new_voices);
        if self
            .effects
            .as_ref()
            .is_some_and(|(previous, delay, _)| *previous != rate || *delay != spec.delay)
        {
            self.effects = None;
        }
        let (_, _, fx) = self
            .effects
            .get_or_insert_with(|| (rate, spec.delay, TrackEffects::new(spec, rate, sr)));
        let mut frames = Vec::with_capacity(count);
        for index in 0..count {
            let time = f64::from(u32::try_from(index).unwrap_or_default()) / sr;
            let (left, right) = mix_voices(&mut self.voices, time, sr);
            frames.push(fx.process(left, right, spec));
        }
        let elapsed = f64::from(u32::try_from(count).unwrap_or_default()) / sr;
        self.voices.retain_mut(|voice| {
            voice.start_sec -= elapsed;
            voice.end_sec -= elapsed;
            voice.end_sec + voice.patch.release_ms.clamp(10.0, 5000.0) / 1000.0 > 0.0
        });
        frames
    }
}

#[derive(Debug, Clone)]
struct TrackEffects {
    delay_l: DelayLine,
    delay_r: DelayLine,
    frames_l: usize,
    frames_r: usize,
    damp_l: f64,
    damp_r: f64,
    combs_l: [CombFilter; 4],
    combs_r: [CombFilter; 4],
    ap_l: [AllpassFilter; 2],
    ap_r: [AllpassFilter; 2],
    dc_l: DcBlocker,
    dc_r: DcBlocker,
}

impl TrackEffects {
    fn new(spec: &TrackSpec, sr_u32: u32, sr: f64) -> Self {
        let max_delay = usize::try_from(sr_u32.saturating_mul(2)).unwrap_or(88_200);
        let frames_l = frames_from_seconds(spec.delay.left_ms.clamp(10.0, 1_900.0) / 1_000.0, sr)
            .min(max_delay.saturating_sub(1))
            .max(1);
        let frames_r = frames_from_seconds(spec.delay.right_ms.clamp(10.0, 1_900.0) / 1_000.0, sr)
            .min(max_delay.saturating_sub(1))
            .max(1);
        Self {
            delay_l: DelayLine::new(max_delay),
            delay_r: DelayLine::new(max_delay),
            frames_l,
            frames_r,
            damp_l: 0.0,
            damp_r: 0.0,
            combs_l: [
                CombFilter::new(1557),
                CombFilter::new(1617),
                CombFilter::new(1491),
                CombFilter::new(1422),
            ],
            combs_r: [
                CombFilter::new(1580),
                CombFilter::new(1640),
                CombFilter::new(1514),
                CombFilter::new(1445),
            ],
            ap_l: [AllpassFilter::new(225), AllpassFilter::new(556)],
            ap_r: [AllpassFilter::new(248), AllpassFilter::new(579)],
            dc_l: DcBlocker::default(),
            dc_r: DcBlocker::default(),
        }
    }

    fn process(&mut self, dry_l: f64, dry_r: f64, spec: &TrackSpec) -> StereoFrame {
        let tap_l = self.delay_l.read(self.frames_l);
        let tap_r = self.delay_r.read(self.frames_r);
        let d_damp = spec.delay.damp.clamp(0.0, 0.92);
        self.damp_l = lerp(tap_l, self.damp_l, d_damp);
        self.damp_r = lerp(tap_r, self.damp_r, d_damp);
        let d_fb = spec.delay.feedback.clamp(0.0, 0.85);
        self.delay_l.write(dry_l + self.damp_r * d_fb);
        self.delay_r.write(dry_r + self.damp_l * d_fb);

        let d_mix = spec.delay.mix.clamp(0.0, 1.0);
        let rev_in_l = dry_l + tap_l * d_mix * 0.6;
        let rev_in_r = dry_r + tap_r * d_mix * 0.6;
        let r_fb = lerp(0.68, 0.89, spec.reverb.room_size.clamp(0.0, 1.0));
        let r_damp = spec.reverb.damp.clamp(0.05, 0.9);
        let mut rev_l = 0.0;
        for c in &mut self.combs_l {
            rev_l += c.process(rev_in_l * 0.25, r_fb, r_damp);
        }
        let mut rev_r = 0.0;
        for c in &mut self.combs_r {
            rev_r += c.process(rev_in_r * 0.25, r_fb, r_damp);
        }
        for ap in &mut self.ap_l {
            rev_l = ap.process(rev_l);
        }
        for ap in &mut self.ap_r {
            rev_r = ap.process(rev_r);
        }
        let r_mix = spec.reverb.mix.clamp(0.0, 1.0);

        let mix_l = dry_l + tap_l * d_mix + rev_l * r_mix * 0.45;
        let mix_r = dry_r + tap_r * d_mix + rev_r * r_mix * 0.45;
        StereoFrame {
            left: self.dc_l.process(mix_l).tanh(),
            right: self.dc_r.process(mix_r).tanh(),
        }
    }
}

fn sample_voice(v: &mut ActiveVoice, sr: f64, env: f64, elapsed: f64) -> f64 {
    let ratio = (v.patch.detune_cents.clamp(0.0, 50.0) / 1_200.0).exp2();
    let pa = advance_phase(&mut v.phase_a, v.freq_hz / ratio, sr);
    let pb = advance_phase(&mut v.phase_b, v.freq_hz * ratio, sr);
    match v.patch.waveform {
        Waveform::Sine => (pa * TAU).sin(),
        Waveform::Triangle => f64::midpoint(triangle(pa), triangle(pb)),
        Waveform::WarmSaw => f64::midpoint(warm_saw(pa), warm_saw(pb)),
        Waveform::Pulse => {
            let sq = if pa < 0.5 { 0.85 } else { -0.85 };
            f64::midpoint(sq, warm_saw(pb) * 0.5)
        }
        Waveform::FmBell => {
            let mod_sig = (pb * 2.0 * TAU).sin() * 1.4 * env;
            (pa * TAU + mod_sig).sin()
        }
        Waveform::SubReese => {
            let sub = ((pa * TAU).sin() * 1.3).tanh() * 0.65;
            let reese = f64::midpoint(warm_saw(pa * 2.0), warm_saw(pb * 2.0)) * 0.55;
            sub + reese
        }
        Waveform::Kick => {
            let pitch_drop = 42.0 + 110.0 * (-38.0 * elapsed).exp();
            let kp = advance_phase(&mut v.phase_b, pitch_drop, sr);
            ((kp * TAU).sin() * 1.5).tanh() * (-7.5 * elapsed).exp()
        }
        Waveform::Snare => {
            let body_p = advance_phase(&mut v.phase_b, 185.0, sr);
            let body = (body_p * TAU).sin() * (-24.0 * elapsed).exp() * 0.55;
            let noise = v.rng.next_bipolar() * (-14.0 * elapsed).exp() * 0.75;
            body + noise
        }
        Waveform::Hat => {
            let noise = v.rng.next_bipolar();
            let prev = v.phase_a;
            v.phase_a = noise;
            (noise - prev) * 0.55 * (-32.0 * elapsed).exp()
        }
        Waveform::Rim => {
            let rp = advance_phase(&mut v.phase_b, 440.0 + 260.0 * (-60.0 * elapsed).exp(), sr);
            let fm = (rp * 2.7 * TAU).sin() * 2.1 * (-55.0 * elapsed).exp();
            (rp * TAU + fm).sin() * (-35.0 * elapsed).exp()
        }
    }
}

fn adsr_env(t: f64, start: f64, end: f64, patch: &OscillatorPatch) -> f64 {
    let atk = (patch.attack_ms.clamp(1.0, 4_000.0)) / 1_000.0;
    let dec = (patch.decay_ms.clamp(5.0, 4_000.0)) / 1_000.0;
    let rel = (patch.release_ms.clamp(10.0, 5_000.0)) / 1_000.0;
    let sus = patch.sustain.clamp(0.0, 1.0);

    if t <= end {
        let elapsed = (t - start).max(0.0);
        if elapsed < atk {
            elapsed / atk
        } else {
            let dec_t = (elapsed - atk) / dec;
            lerp(sus, 1.0, (-3.0 * dec_t).exp())
        }
    } else {
        let rel_t = ((t - end) / rel).clamp(0.0, 1.0);
        sus * (1.0 - rel_t).powf(2.0)
    }
}

fn frames_from_seconds(seconds: f64, sample_rate: f64) -> usize {
    let target = (seconds * sample_rate).round().clamp(1.0, 16_777_215.0);
    let mut acc = 0_u32;
    for bit in (0_u8..24_u8).rev() {
        let step = f64::from(1_u32 << bit);
        if f64::from(acc) + step <= target {
            acc += 1_u32 << bit;
        }
    }
    usize::try_from(acc).unwrap_or(1).max(1)
}
