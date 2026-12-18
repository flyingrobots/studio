//! Continuous bar-quantized multi-agent jam mixer.

use super::track::{
    DelaySpec, LiveMixer, NoteEvent, OscillatorPatch, ReverbSpec, TrackSpec, Waveform,
};
use super::wav::StereoFrame;

/// One agent-owned channel in a live jam session.
#[derive(Debug, Clone, PartialEq)]
pub struct JamChannel {
    /// Owning agent identifier.
    pub owner: String,
    /// Whether this channel is muted.
    pub muted: bool,
    /// Active synth or percussion patch.
    pub patch: OscillatorPatch,
    /// Pattern notes quantized within the loop.
    pub notes: Vec<NoteEvent>,
}

impl Default for JamChannel {
    fn default() -> Self {
        Self {
            owner: String::new(),
            muted: false,
            patch: OscillatorPatch {
                waveform: Waveform::Triangle,
                detune_cents: 8.0,
                cutoff_hz: 1_200.0,
                resonance: 0.2,
                attack_ms: 20.0,
                decay_ms: 250.0,
                sustain: 0.7,
                release_ms: 350.0,
            },
            notes: Vec::new(),
        }
    }
}

/// A queued bar-quantized update to one channel.
#[derive(Debug, Clone, PartialEq)]
pub enum JamCommand {
    /// Sets channel owner.
    Claim {
        /// Channel index `0..8`.
        channel: usize,
        /// Owning agent name.
        owner: String,
    },
    /// Sets channel mute state.
    Mute {
        /// Channel index `0..8`.
        channel: usize,
        /// Mute flag.
        muted: bool,
    },
    /// Replaces a channel's patch.
    SetPatch {
        /// Channel index `0..8`.
        channel: usize,
        /// New oscillator/percussion patch.
        patch: OscillatorPatch,
    },
    /// Replaces a channel's note pattern.
    SetNotes {
        /// Channel index `0..8`.
        channel: usize,
        /// Replacement notes.
        notes: Vec<NoteEvent>,
    },
    /// Updates session tempo.
    SetBpm(f64),
}

/// Multi-channel bar-quantized jam session.
#[derive(Debug, Clone)]
pub struct JamSession {
    /// Tempo in BPM.
    pub bpm: f64,
    /// Ticks per quarter-note beat.
    pub ticks_per_beat: u64,
    /// Number of bars in the loop.
    pub loop_bars: u64,
    /// Eight independent channels (`0..8`).
    pub channels: [JamChannel; 8],
    /// Stereo delay settings.
    pub delay: DelaySpec,
    /// Stereo reverb settings.
    pub reverb: ReverbSpec,
    bar_counter: u64,
    pending: Vec<JamCommand>,
    mixer: LiveMixer,
}

impl Default for JamSession {
    fn default() -> Self {
        Self {
            bpm: 92.0,
            ticks_per_beat: 4,
            loop_bars: 4,
            channels: core::array::from_fn(|_| JamChannel::default()),
            delay: DelaySpec {
                left_ms: 244.0,
                right_ms: 326.0,
                feedback: 0.42,
                damp: 0.48,
                mix: 0.28,
            },
            reverb: ReverbSpec {
                room_size: 0.72,
                damp: 0.35,
                mix: 0.34,
            },
            bar_counter: 0,
            pending: Vec::new(),
            mixer: LiveMixer::default(),
        }
    }
}

impl JamSession {
    /// Queues a command to take effect at the next bar boundary.
    pub fn queue(&mut self, cmd: JamCommand) {
        self.pending.push(cmd);
    }

    /// Returns the current bar index (0-based).
    pub fn bar_index(&self) -> u64 {
        self.bar_counter
    }

    /// Applies queued commands and renders the next bar (`4` beats) at `sample_rate`.
    pub fn render_next_bar(&mut self, sample_rate: u32) -> Vec<StereoFrame> {
        self.apply_pending();
        let bar_ticks = self.ticks_per_beat.max(1) * 4;
        let current_bar_in_loop = self.bar_counter % self.loop_bars.max(1);
        let window_start = current_bar_in_loop * bar_ticks;
        let window_end = window_start + bar_ticks;

        let mut patches = Vec::with_capacity(8);
        let mut notes = Vec::new();
        for (ch_idx, ch) in self.channels.iter().enumerate() {
            patches.push(ch.patch);
            if ch.muted {
                self.mixer.silence(ch_idx);
                continue;
            }
            for note in &ch.notes {
                if note.start_tick >= window_start && note.start_tick < window_end {
                    notes.push(NoteEvent {
                        channel: ch_idx,
                        midi: note.midi,
                        start_tick: note.start_tick - window_start,
                        duration_ticks: note
                            .duration_ticks
                            .min(bar_ticks.saturating_mul(self.loop_bars.max(1))),
                        velocity: note.velocity,
                    });
                }
            }
        }

        let spec = TrackSpec {
            bpm: self.bpm,
            ticks_per_beat: self.ticks_per_beat,
            patches,
            notes,
            delay: self.delay,
            reverb: self.reverb,
        };
        let rendered = self.mixer.bar(&spec, sample_rate.max(8000));
        self.bar_counter = self.bar_counter.saturating_add(1);
        rendered
    }

    fn apply_pending(&mut self) {
        let queued = core::mem::take(&mut self.pending);
        for cmd in queued {
            match cmd {
                JamCommand::Claim { channel, owner } => {
                    if let Some(ch) = self.channels.get_mut(channel) {
                        ch.owner = owner;
                    }
                }
                JamCommand::Mute { channel, muted } => {
                    if let Some(ch) = self.channels.get_mut(channel) {
                        ch.muted = muted;
                    }
                }
                JamCommand::SetPatch { channel, patch } => {
                    if let Some(ch) = self.channels.get_mut(channel) {
                        ch.patch = patch;
                    }
                }
                JamCommand::SetNotes { channel, notes } => {
                    if let Some(ch) = self.channels.get_mut(channel) {
                        ch.notes = notes;
                    }
                }
                JamCommand::SetBpm(bpm) => {
                    if bpm.is_finite() {
                        self.bpm = bpm.clamp(40.0, 200.0);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_sustains_across_the_bar_line() {
        let mut session = JamSession::default();
        session.queue(JamCommand::SetNotes {
            channel: 0,
            notes: vec![NoteEvent {
                channel: 0,
                midi: 60,
                start_tick: 15,
                duration_ticks: 8,
                velocity: 0.8,
            }],
        });
        session.render_next_bar(8000);
        let second = session.render_next_bar(8000);
        assert!(
            second
                .iter()
                .take(4000)
                .any(|frame| frame.left.abs() > 0.01)
        );
    }
}
