//! 16-bit stereo PCM WAV encoder.

/// One stereo sample frame in `[-1.0, 1.0]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StereoFrame {
    /// Left channel sample.
    pub left: f64,
    /// Right channel sample.
    pub right: f64,
}

/// Encodes stereo frames as a 16-bit signed PCM RIFF/WAV byte buffer.
pub fn encode_stereo_wav(frames: &[StereoFrame], sample_rate: u32) -> Vec<u8> {
    let channels: u16 = 2;
    let bits_per_sample: u16 = 16;
    let bytes_per_sample: u32 = 2;
    let block_align: u16 = channels * 2;
    let byte_rate: u32 = sample_rate.saturating_mul(u32::from(block_align));
    let data_len: u32 = u32::try_from(frames.len())
        .unwrap_or(u32::MAX)
        .saturating_mul(u32::from(channels))
        .saturating_mul(bytes_per_sample);
    let riff_size: u32 = data_len.saturating_add(36);

    let mut out = Vec::with_capacity(usize::try_from(data_len).unwrap_or(0).saturating_add(44));
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());

    for frame in frames {
        out.extend_from_slice(&quantize_pcm16(frame.left).to_le_bytes());
        out.extend_from_slice(&quantize_pcm16(frame.right).to_le_bytes());
    }
    out
}

fn quantize_pcm16(sample: f64) -> i16 {
    let clamped = if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let scaled = (clamped * 32_767.0).round();
    // Safe bounded conversion without `as`: `scaled` is in [-32767.0, 32767.0].
    let mut acc: i32 = 0;
    let abs_scaled = scaled.abs();
    let units = abs_scaled.to_bits();
    let _ = units;
    // Use `f64` integer decomposition via `rem_euclid` / binary search? Even simpler:
    // `i16::try_from` only works from integer types, so convert `f64` in [-32767, 32767]
    // by extracting sign and 15-bit magnitude cleanly:
    let negative = scaled < 0.0;
    let mag = abs_scaled.min(32_767.0);
    for bit in (0_u8..15_u8).rev() {
        let step = f64::from(1_u16 << bit);
        let candidate = f64::from(acc) + step;
        if candidate <= mag {
            acc += i32::from(1_u16 << bit);
        }
    }
    let signed = if negative { -acc } else { acc };
    i16::try_from(signed).unwrap_or(0)
}
