//! Low-latency 16 kHz mono audio capture via Win32 winmm waveIn API.
//! Zero external crates; automatic Windows resampling to 16 kHz mono 16-bit PCM.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crate::win32;

pub const SAMPLE_RATE: usize = 16_000;
const CHUNK_SAMPLES: usize = 320; // 20 ms per ping-pong buffer
const NUM_BUFFERS: usize = 4;
const MAX_CAPTURE_SAMPLES: usize = SAMPLE_RATE * 600; // 10 min safety cap (~38 MB)

pub struct Snapshot {
    pub samples: Vec<f32>,
    pub start_sample: usize,
    pub fell_behind: bool,
}

#[derive(Default)]
struct CaptureState {
    samples: Vec<f32>,
    base_sample: usize,
    /// Smoothed 9-bar reactive levels in [0.0, 1.0] for the waveform pill
    bars: [f32; 9],
    rms: f32,
    error: Option<String>,
}

pub struct Recorder {
    device: String,
    active: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    state: Arc<Mutex<CaptureState>>,
    worker: Option<JoinHandle<()>>,
    stop_event: usize, // HANDLE cast for cross-thread SetEvent
}

impl Recorder {
    pub fn new(device: String) -> Self {
        Self {
            device,
            active: Arc::new(AtomicBool::new(false)),
            stop_flag: Arc::new(AtomicBool::new(false)),
            state: Arc::new(Mutex::new(CaptureState::default())),
            worker: None,
            stop_event: 0,
        }
    }

    pub fn set_device(&mut self, device: String) {
        self.device = device;
    }

    pub fn start(&mut self) -> Result<(), String> {
        self.abort();
        {
            let mut st = self.state.lock().unwrap();
            st.samples.clear();
            st.base_sample = 0;
            st.bars = [0.0; 9];
            st.rms = 0.0;
            st.error = None;
        }
        self.stop_flag.store(false, Ordering::Release);
        let device_id = resolve_device_id(&self.device);
        let event = unsafe { win32::CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            return Err("Could not create audio capture event.".to_string());
        }
        self.stop_event = event as usize;

        let active = Arc::clone(&self.active);
        let stop_flag = Arc::clone(&self.stop_flag);
        let state = Arc::clone(&self.state);
        let event_raw = event as usize;

        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);

        let handle = thread::Builder::new()
            .name("utterleaf-audio".to_string())
            .spawn(move || {
                capture_thread(device_id, event_raw as win32::HANDLE, active, stop_flag, state, ready_tx);
            })
            .map_err(|e| format!("Could not start audio thread: {e}"))?;

        self.worker = Some(handle);
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => {
                self.abort();
                Err(e)
            }
            Err(_) => {
                self.abort();
                Err("Audio capture thread exited unexpectedly.".to_string())
            }
        }
    }

    pub fn stop(&mut self) -> Vec<f32> {
        self.stop_flag.store(true, Ordering::Release);
        if self.stop_event != 0 {
            unsafe {
                win32::SetEvent(self.stop_event as win32::HANDLE);
            }
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        if self.stop_event != 0 {
            unsafe {
                win32::CloseHandle(self.stop_event as win32::HANDLE);
            }
            self.stop_event = 0;
        }
        self.active.store(false, Ordering::Release);
        let mut st = self.state.lock().unwrap();
        st.bars = [0.0; 9];
        st.rms = 0.0;
        std::mem::take(&mut st.samples)
    }

    pub fn abort(&mut self) {
        let _ = self.stop();
    }

    pub fn levels(&self) -> ([f32; 9], f32) {
        let st = self.state.lock().unwrap();
        (st.bars, st.rms)
    }

    /// Snapshot audio starting at `anchor_sample` up to `max_seconds`.
    /// Sets `fell_behind = true` if the anchor was evicted or exceeds `max_seconds`,
    /// so the caller knows to fall back to a complete take decode rather than dropping words.
    pub fn snapshot_from(&self, anchor_sample: usize, max_seconds: f32) -> Snapshot {
        let st = self.state.lock().unwrap();
        let max_samples = ((max_seconds.max(0.5)) * SAMPLE_RATE as f32) as usize;
        if anchor_sample < st.base_sample {
            let start_idx = st.samples.len().saturating_sub(max_samples);
            return Snapshot {
                samples: st.samples[start_idx..].to_vec(),
                start_sample: st.base_sample + start_idx,
                fell_behind: true,
            };
        }
        let rel = (anchor_sample - st.base_sample).min(st.samples.len());
        let avail = st.samples.len() - rel;
        if avail > max_samples {
            let start_idx = st.samples.len() - max_samples;
            return Snapshot {
                samples: st.samples[start_idx..].to_vec(),
                start_sample: st.base_sample + start_idx,
                fell_behind: true,
            };
        }
        Snapshot {
            samples: st.samples[rel..].to_vec(),
            start_sample: st.base_sample + rel,
            fell_behind: false,
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.abort();
    }
}

pub fn list_input_devices() -> Vec<String> {
    let mut names = Vec::new();
    unsafe {
        let count = win32::waveInGetNumDevs();
        for idx in 0..count {
            let mut caps: win32::WAVEINCAPSW = std::mem::zeroed();
            let rc = win32::waveInGetDevCapsW(
                idx as usize,
                &mut caps,
                std::mem::size_of::<win32::WAVEINCAPSW>() as u32,
            );
            if rc == 0 {
                let name = win32::from_wide(&caps.sz_pname).trim().to_string();
                if !name.is_empty() && !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    names
}

fn resolve_device_id(wanted: &str) -> u32 {
    let target = wanted.trim();
    if target.is_empty() || target.eq_ignore_ascii_case("system default") {
        return win32::WAVE_MAPPER;
    }
    unsafe {
        let count = win32::waveInGetNumDevs();
        for idx in 0..count {
            let mut caps: win32::WAVEINCAPSW = std::mem::zeroed();
            if win32::waveInGetDevCapsW(
                idx as usize,
                &mut caps,
                std::mem::size_of::<win32::WAVEINCAPSW>() as u32,
            ) == 0
            {
                let name = win32::from_wide(&caps.sz_pname);
                if name.trim().eq_ignore_ascii_case(target) {
                    return idx;
                }
            }
        }
    }
    win32::WAVE_MAPPER
}

fn capture_thread(
    device_id: u32,
    event: win32::HANDLE,
    active: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    state: Arc<Mutex<CaptureState>>,
    ready_tx: std::sync::mpsc::SyncSender<Result<(), String>>,
) {
    let fmt = win32::WAVEFORMATEX {
        w_format_tag: win32::WAVE_FORMAT_PCM,
        n_channels: 1,
        n_samples_per_sec: SAMPLE_RATE as u32,
        n_avg_bytes_per_sec: (SAMPLE_RATE * 2) as u32,
        n_block_align: 2,
        w_bits_per_sample: 16,
        cb_size: 0,
    };
    let mut hwi: win32::HWAVEIN = std::ptr::null_mut();
    let rc = unsafe {
        win32::waveInOpen(
            &mut hwi,
            device_id,
            &fmt,
            event as usize,
            0,
            win32::CALLBACK_EVENT,
        )
    };
    if rc != 0 || hwi.is_null() {
        let _ = ready_tx.send(Err(format!("Microphone unavailable (winmm error {rc}).")));
        return;
    }

    let mut bufs: Vec<Box<[i16; CHUNK_SAMPLES]>> = (0..NUM_BUFFERS)
        .map(|_| Box::new([0i16; CHUNK_SAMPLES]))
        .collect();
    let mut hdrs: Vec<Box<win32::WAVEHDR>> = bufs
        .iter_mut()
        .map(|b| {
            Box::new(win32::WAVEHDR {
                lp_data: b.as_mut_ptr() as *mut u8,
                dw_buffer_length: (CHUNK_SAMPLES * 2) as u32,
                dw_bytes_recorded: 0,
                dw_user: 0,
                dw_flags: 0,
                dw_loops: 0,
                lp_next: std::ptr::null_mut(),
                reserved: 0,
            })
        })
        .collect();

    unsafe {
        for hdr in &mut hdrs {
            let p = hdr.as_mut() as *mut win32::WAVEHDR;
            let sz = std::mem::size_of::<win32::WAVEHDR>() as u32;
            if win32::waveInPrepareHeader(hwi, p, sz) != 0
                || win32::waveInAddBuffer(hwi, p, sz) != 0
            {
                let _ = win32::waveInReset(hwi);
                let _ = win32::waveInClose(hwi);
                let _ = ready_tx.send(Err("Could not queue microphone buffers.".to_string()));
                return;
            }
        }
        if win32::waveInStart(hwi) != 0 {
            let _ = win32::waveInReset(hwi);
            let _ = win32::waveInClose(hwi);
            let _ = ready_tx.send(Err("Could not start microphone stream.".to_string()));
            return;
        }
    }

    active.store(true, Ordering::Release);
    let _ = ready_tx.send(Ok(()));

    let mut scratch = Vec::with_capacity(CHUNK_SAMPLES);
    while !stop_flag.load(Ordering::Acquire) {
        unsafe {
            let _ = win32::WaitForSingleObject(event, 40);
        }
        let mut got_any = false;
        for (idx, hdr) in hdrs.iter_mut().enumerate() {
            if (hdr.dw_flags & win32::WHDR_DONE) == 0 {
                continue;
            }
            got_any = true;
            let n = ((hdr.dw_bytes_recorded as usize) / 2).min(CHUNK_SAMPLES);
            if n > 0 {
                scratch.clear();
                let mut sum_sq = 0.0f32;
                let mut band_energy = [0.0f32; 9];
                let slice = &bufs[idx][..n];
                for (i, &s) in slice.iter().enumerate() {
                    let f = (s as f32) * (1.0 / 32768.0);
                    scratch.push(f);
                    sum_sq += f * f;
                    // Lightweight 9-subband envelope using local temporal slices + derivative emphasis
                    let b = (i * 9) / n;
                    let diff = if i > 0 {
                        (f - (slice[i - 1] as f32) * (1.0 / 32768.0)).abs()
                    } else {
                        f.abs()
                    };
                    let weight = if b == 4 { 1.35 } else if b == 3 || b == 5 { 1.2 } else { 1.0 };
                    band_energy[b] += (f.abs() * 0.75 + diff * 0.35) * weight;
                }
                let rms = (sum_sq / n as f32).sqrt();
                let mut st = state.lock().unwrap();
                if st.samples.len() + scratch.len() > MAX_CAPTURE_SAMPLES {
                    let drop_n = (st.samples.len() + scratch.len()) - MAX_CAPTURE_SAMPLES;
                    st.samples.drain(..drop_n);
                    st.base_sample += drop_n;
                }
                st.samples.extend_from_slice(&scratch);
                st.rms = st.rms * 0.55 + rms * 0.45;
                let per_band = (n as f32 / 9.0).max(1.0);
                for b in 0..9 {
                    let norm = ((band_energy[b] / per_band) * 7.5).clamp(0.0, 1.0);
                    let target = norm.powf(0.72);
                    // Fast attack, smooth decay for fluid waveform animation
                    let cur = st.bars[b];
                    st.bars[b] = if target > cur {
                        cur * 0.35 + target * 0.65
                    } else {
                        cur * 0.72 + target * 0.28
                    };
                }
            }
            if !stop_flag.load(Ordering::Acquire) {
                unsafe {
                    let p = hdr.as_mut() as *mut win32::WAVEHDR;
                    let sz = std::mem::size_of::<win32::WAVEHDR>() as u32;
                    if win32::waveInAddBuffer(hwi, p, sz) != 0 {
                        state.lock().unwrap().error = Some("Microphone stream interrupted.".to_string());
                        stop_flag.store(true, Ordering::Release);
                        break;
                    }
                }
            }
        }
        let _ = got_any;
    }

    unsafe {
        let _ = win32::waveInReset(hwi);
        for hdr in &mut hdrs {
            let p = hdr.as_mut() as *mut win32::WAVEHDR;
            let sz = std::mem::size_of::<win32::WAVEHDR>() as u32;
            if (hdr.dw_flags & win32::WHDR_PREPARED) != 0 {
                let _ = win32::waveInUnprepareHeader(hwi, p, sz);
            }
        }
        let _ = win32::waveInClose(hwi);
    }
    active.store(false, Ordering::Release);
}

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
    if audio_format != win32::WAVE_FORMAT_PCM || bits != 16 {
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
