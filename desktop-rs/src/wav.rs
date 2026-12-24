//! Shared PCM WAV decoding for offline transcription.

pub const SAMPLE_RATE: usize = 16_000;
pub(crate) const MAX_CAPTURE_SAMPLES: usize = SAMPLE_RATE * 600;

const MAX_WAV_FILE_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB ingress cap

/// Parse an integer 16-bit PCM WAV byte slice into 16 kHz mono f32 samples.
/// Uses checked offset arithmetic and rejects malformed, truncated, or non-PCM inputs.
pub fn decode_wav_16k_bytes(bytes: &[u8]) -> Result<Vec<f32>, String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("Unsupported or truncated WAV header.".to_string());
    }
    let mut pos = 12usize;
    let mut audio_format = 0u16;
    let mut channels = 0u16;
    let mut sr = 0u32;
    let mut bits = 0u16;
    let mut seen_fmt = false;
    let mut pcm_data: Option<&[u8]> = None;

    while let Some(header_end) = pos.checked_add(8)
        && header_end <= bytes.len()
    {
        let id = &bytes[pos..pos + 4];
        let sz = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]) as usize;
        let data_end = header_end
            .checked_add(sz)
            .ok_or_else(|| "WAV chunk size overflow.".to_string())?;
        if data_end > bytes.len() {
            return Err("WAV chunk extends past end of file.".to_string());
        }
        let chunk = &bytes[header_end..data_end];
        if id == b"fmt " {
            if chunk.len() < 16 {
                return Err("WAV fmt chunk is truncated.".to_string());
            }
            audio_format = u16::from_le_bytes([chunk[0], chunk[1]]);
            channels = u16::from_le_bytes([chunk[2], chunk[3]]);
            sr = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            bits = u16::from_le_bytes([chunk[14], chunk[15]]);
            seen_fmt = true;
        } else if id == b"data" {
            pcm_data = Some(chunk);
        }
        pos = data_end
            .checked_add(sz & 1)
            .ok_or_else(|| "WAV chunk alignment overflow.".to_string())?;
    }

    if !seen_fmt {
        return Err("WAV is missing required fmt chunk.".to_string());
    }
    if audio_format != 1 || bits != 16 {
        return Err("WAV must be 16-bit integer PCM (format tag 1).".to_string());
    }
    if !(1..=8).contains(&channels) {
        return Err(format!("Unsupported WAV channel count: {channels}."));
    }
    if !(8_000..=192_000).contains(&sr) {
        return Err(format!("Unsupported WAV sample rate: {sr} Hz."));
    }
    let pcm = pcm_data.ok_or_else(|| "WAV is missing data chunk.".to_string())?;
    let frame_bytes = (channels as usize).checked_mul(2).ok_or("Frame stride overflow.")?;
    if pcm.is_empty() || !pcm.len().is_multiple_of(frame_bytes) {
        return Err("WAV data chunk is empty or misaligned to sample frame size.".to_string());
    }

    let frames = pcm.len() / frame_bytes;
    let mut mono = Vec::with_capacity(frames);
    for f in 0..frames {
        let mut acc = 0.0f32;
        for ch in 0..channels as usize {
            let off = f * frame_bytes + ch * 2;
            let sample = i16::from_le_bytes([pcm[off], pcm[off + 1]]);
            acc += sample as f32 / 32768.0;
        }
        mono.push(acc / channels as f32);
    }
    if sr == SAMPLE_RATE as u32 {
        return Ok(mono);
    }
    let out_len = ((mono.len() as u128 * SAMPLE_RATE as u128) / sr as u128)
        .max(1)
        .min(MAX_CAPTURE_SAMPLES as u128) as usize;
    let ratio = sr as f64 / SAMPLE_RATE as f64;
    let mut resampled = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_pos = i as f64 * ratio;
        let idx = (src_pos as usize).min(mono.len() - 1);
        let frac = (src_pos - idx as f64) as f32;
        let next = (idx + 1).min(mono.len() - 1);
        resampled.push(mono[idx] * (1.0 - frac) + mono[next] * frac);
    }
    Ok(resampled)
}

/// Read an integer PCM WAV file (bounded to 128 MiB) into 16 kHz mono f32.
pub fn load_wav_16k(path: &std::path::Path) -> Result<Vec<f32>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Could not stat WAV: {e}"))?;
    if !meta.is_file() {
        return Err("WAV path is not a regular file.".to_string());
    }
    if meta.len() > MAX_WAV_FILE_BYTES {
        return Err("WAV file exceeds 128 MiB limit.".to_string());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read WAV: {e}"))?;
    decode_wav_16k_bytes(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_wav(fmt_tag: u16, channels: u16, sr: u32, bits: u16, samples: &[i16]) -> Vec<u8> {
        let data_bytes = (samples.len() * 2) as u32;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&fmt_tag.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sr.to_le_bytes());
        out.extend_from_slice(&(sr * channels as u32 * (bits as u32 / 8)).to_le_bytes());
        out.extend_from_slice(&(channels * (bits / 8)).to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for &s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    #[test]
    fn wav_decoder_accepts_valid_pcm_and_rejects_malformed_controls() {
        let valid = make_wav(1, 1, 16_000, 16, &[0, 16384, -16384, 0]);
        let decoded = decode_wav_16k_bytes(&valid).unwrap();
        assert_eq!(decoded.len(), 4);
        assert!((decoded[1] - 0.5).abs() < 1e-3);

        // Negative controls (rust-input-review)
        assert!(decode_wav_16k_bytes(b"RIFF\x00\x00").is_err()); // truncated
        assert!(decode_wav_16k_bytes(&make_wav(3, 1, 16_000, 16, &[0, 1])).is_err()); // IEEE float rejected
        assert!(decode_wav_16k_bytes(&make_wav(1, 1, 0, 16, &[0, 1])).is_err()); // zero sample rate
        assert!(decode_wav_16k_bytes(&make_wav(1, 0, 16_000, 16, &[0, 1])).is_err()); // zero channels
        let mut overflow = make_wav(1, 1, 16_000, 16, &[0, 1]);
        overflow[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_wav_16k_bytes(&overflow).is_err()); // chunk size overflow
    }
}
