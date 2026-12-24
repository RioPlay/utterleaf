//! Gentle, procedurally synthesized soft-chime audio cues played asynchronously via Win32 PlaySoundW.
//! All waveforms are generated once into static memory so async SND_MEMORY playback never dangles.

use std::f32::consts::PI;
use std::sync::OnceLock;

use crate::win32;

const SAMPLE_RATE: u32 = 24_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    Start,
    Stop,
    Lock,
    Ok,
    Error,
}

struct CueBank {
    start: Vec<u8>,
    stop: Vec<u8>,
    lock: Vec<u8>,
    ok: Vec<u8>,
    error: Vec<u8>,
}

fn synth_wav(notes: &[(f32, f32, f32, f32)]) -> Vec<u8> {
    // Each tuple: (start_sec, dur_sec, freq_hz, gain)
    let total_sec = notes
        .iter()
        .map(|(s, d, _, _)| s + d)
        .fold(0.05f32, f32::max);
    let total_samples = ((total_sec * SAMPLE_RATE as f32).ceil() as usize).max(1);
    let mut mix = vec![0.0f32; total_samples];

    for &(start_s, dur_s, freq, gain) in notes {
        let i0 = (start_s * SAMPLE_RATE as f32) as usize;
        let len = (dur_s * SAMPLE_RATE as f32) as usize;
        if len == 0 {
            continue;
        }
        let attack = (0.008 * SAMPLE_RATE as f32).max(1.0);
        for k in 0..len {
            let idx = i0 + k;
            if idx >= total_samples {
                break;
            }
            let t = k as f32 / SAMPLE_RATE as f32;
            let env_in = if (k as f32) < attack {
                0.5 - 0.5 * (PI * (k as f32) / attack).cos()
            } else {
                1.0
            };
            let progress = k as f32 / len as f32;
            let env_out = (1.0 - progress).powf(2.2);
            // Warm fundamental + subtle soft 2nd harmonic (marimba-like, never harsh)
            let sig = (2.0 * PI * freq * t).sin() + 0.14 * (4.0 * PI * freq * t).sin();
            mix[idx] += sig * gain * env_in * env_out;
        }
    }

    let data_bytes = (total_samples * 2) as u32;
    let riff_size = 36 + data_bytes;
    let mut wav = Vec::with_capacity((44 + data_bytes) as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for s in mix {
        let clamped = s.clamp(-0.95, 0.95);
        wav.extend_from_slice(&((clamped * 32767.0) as i16).to_le_bytes());
    }
    wav
}

fn bank() -> &'static CueBank {
    static BANK: OnceLock<CueBank> = OnceLock::new();
    BANK.get_or_init(|| CueBank {
        // Gentle rising soft pop (523Hz -> 659Hz, low volume)
        start: synth_wav(&[(0.0, 0.055, 523.25, 0.14), (0.032, 0.065, 659.25, 0.13)]),
        // Subtle descending soft click (523Hz -> 392Hz)
        stop: synth_wav(&[(0.0, 0.050, 523.25, 0.11), (0.028, 0.060, 392.00, 0.10)]),
        // Crisp double chime for hands-free lock
        lock: synth_wav(&[(0.0, 0.055, 587.33, 0.14), (0.055, 0.085, 880.00, 0.14)]),
        // Soft subtle confirmation tick
        ok: synth_wav(&[(0.0, 0.045, 783.99, 0.09)]),
        // Low muted double thud for error
        error: synth_wav(&[(0.0, 0.070, 246.94, 0.16), (0.075, 0.090, 196.00, 0.15)]),
    })
}

pub fn play(cue: Cue, enabled: bool) {
    if !enabled {
        return;
    }
    let b = bank();
    let wav = match cue {
        Cue::Start => &b.start,
        Cue::Stop => &b.stop,
        Cue::Lock => &b.lock,
        Cue::Ok => &b.ok,
        Cue::Error => &b.error,
    };
    unsafe {
        // Buffers live in a 'static OnceLock so SND_MEMORY | SND_ASYNC is completely memory-safe.
        let _ = win32::PlaySoundW(
            wav.as_ptr() as *const u16,
            std::ptr::null_mut(),
            win32::SND_MEMORY | win32::SND_ASYNC | win32::SND_NODEFAULT,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesized_cues_are_valid_riff_wavs() {
        let b = bank();
        for wav in [&b.start, &b.stop, &b.lock, &b.ok, &b.error] {
            assert!(wav.len() > 100);
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
        }
    }
}
