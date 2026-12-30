//! Low-latency 16 kHz mono audio capture via Win32 winmm waveIn API.
//! Zero external crates; automatic Windows resampling to 16 kHz mono 16-bit PCM.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::win32;

pub use crate::wav::{SAMPLE_RATE, decode_wav_16k_bytes, load_wav_16k};
use crate::wav::MAX_CAPTURE_SAMPLES;
const CHUNK_SAMPLES: usize = 320; // 20 ms per ping-pong buffer
const NUM_BUFFERS: usize = 4;
/// Capture kept after the shortcut is lifted, so a word still being spoken
/// is not cut off. The Python app uses the same length.
const RELEASE_TAIL: Duration = Duration::from_millis(160);

const RECORDING: u8 = 0;
/// Keep the tail and everything the device still holds.
const FINISH: u8 = 1;
/// The take is being thrown away.
const ABORT: u8 = 2;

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
    request: Arc<AtomicU8>,
    state: Arc<Mutex<CaptureState>>,
    worker: Option<JoinHandle<()>>,
    stop_event: usize, // HANDLE cast for cross-thread SetEvent
}

impl Recorder {
    pub fn new(device: String) -> Self {
        Self {
            device,
            request: Arc::new(AtomicU8::new(RECORDING)),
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
        self.request.store(RECORDING, Ordering::Release);
        let device_id = resolve_device_id(&self.device);
        let event = unsafe { win32::CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            return Err("Could not create audio capture event.".to_string());
        }
        self.stop_event = event as usize;

        let request = Arc::clone(&self.request);
        let state = Arc::clone(&self.state);
        let event_raw = event as usize;

        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);

        let handle = thread::Builder::new()
            .name("utterleaf-audio".to_string())
            .spawn(move || {
                capture_thread(device_id, event_raw as win32::HANDLE, request, state, ready_tx);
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

    /// End the take and return all of it. Blocks for the release tail.
    pub fn stop(&mut self) -> Vec<f32> {
        self.end(FINISH)
    }

    /// End the take at once and discard it.
    pub fn abort(&mut self) {
        let _ = self.end(ABORT);
    }

    fn end(&mut self, request: u8) -> Vec<f32> {
        self.request.store(request, Ordering::Release);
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
        let mut st = self.state.lock().unwrap();
        st.bars = [0.0; 9];
        st.rms = 0.0;
        std::mem::take(&mut st.samples)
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
    request: Arc<AtomicU8>,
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

    // Neither vector is resized, so the pointers the device holds stay valid.
    let mut bufs = vec![[0i16; CHUNK_SAMPLES]; NUM_BUFFERS];
    let mut hdrs: Vec<win32::WAVEHDR> = bufs
        .iter_mut()
        .map(|b| win32::WAVEHDR {
            lp_data: b.as_mut_ptr() as *mut u8,
            dw_buffer_length: (CHUNK_SAMPLES * 2) as u32,
            dw_bytes_recorded: 0,
            dw_user: 0,
            dw_flags: 0,
            dw_loops: 0,
            lp_next: std::ptr::null_mut(),
            reserved: 0,
        })
        .collect();

    unsafe {
        for hdr in &mut hdrs {
            let p = hdr as *mut win32::WAVEHDR;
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

    let _ = ready_tx.send(Ok(()));

    let mut input = WaveIn { hwi, event, bufs, hdrs, next: 0 };
    if !capture(&mut input, &request, RELEASE_TAIL, |chunk| absorb(&state, chunk)) {
        state.lock().unwrap().error = Some("Microphone stream interrupted.".to_string());
    }

    unsafe {
        for hdr in &mut input.hdrs {
            let p = hdr as *mut win32::WAVEHDR;
            let sz = std::mem::size_of::<win32::WAVEHDR>() as u32;
            if (hdr.dw_flags & win32::WHDR_PREPARED) != 0 {
                let _ = win32::waveInUnprepareHeader(hwi, p, sz);
            }
        }
        if win32::waveInClose(hwi) != 0 {
            // The driver may still own the buffers, so leak them.
            std::mem::forget(input);
        }
    }
}

/// An input stream that fills queued buffers in order.
trait Input {
    /// Wait briefly for more audio.
    fn wait(&mut self);
    /// Pass every filled buffer to `sink`, oldest first, queueing it again if
    /// `requeue`. False when the device refused a buffer.
    fn drain(&mut self, requeue: bool, sink: &mut impl FnMut(&[i16])) -> bool;
    /// Stop the stream. Queued buffers come back with whatever they hold.
    fn halt(&mut self);
}

/// Capture until asked to end. A finished take keeps the tail and then collects
/// what the device still holds. False when the stream failed early.
fn capture(
    input: &mut impl Input,
    request: &AtomicU8,
    tail: Duration,
    mut sink: impl FnMut(&[i16]),
) -> bool {
    let mut healthy = true;
    while healthy && request.load(Ordering::Acquire) == RECORDING {
        input.wait();
        healthy = input.drain(true, &mut sink);
    }
    let released = Instant::now();
    while healthy && request.load(Ordering::Acquire) == FINISH && released.elapsed() < tail {
        input.wait();
        healthy = input.drain(true, &mut sink);
    }
    input.halt();
    input.drain(false, &mut sink);
    healthy
}

struct WaveIn {
    hwi: win32::HWAVEIN,
    event: win32::HANDLE,
    bufs: Vec<[i16; CHUNK_SAMPLES]>,
    hdrs: Vec<win32::WAVEHDR>,
    /// The buffer the device fills next; reading in this order keeps speech in order.
    next: usize,
}

impl Input for WaveIn {
    fn wait(&mut self) {
        // The event is the one the device was opened with.
        unsafe {
            let _ = win32::WaitForSingleObject(self.event, 40);
        }
    }

    fn drain(&mut self, requeue: bool, sink: &mut impl FnMut(&[i16])) -> bool {
        let buffers = self.hdrs.len();
        for _ in 0..buffers {
            let hdr = &mut self.hdrs[self.next];
            if (hdr.dw_flags & win32::WHDR_DONE) == 0 {
                break;
            }
            let n = ((hdr.dw_bytes_recorded as usize) / 2).min(CHUNK_SAMPLES);
            if n > 0 {
                sink(&self.bufs[self.next][..n]);
            }
            // Read once, even if the device refuses the buffer back.
            hdr.dw_flags &= !win32::WHDR_DONE;
            self.next = (self.next + 1) % buffers;
            if requeue {
                let p = hdr as *mut win32::WAVEHDR;
                let sz = std::mem::size_of::<win32::WAVEHDR>() as u32;
                // The header and its buffer stay alive until the device closes.
                if unsafe { win32::waveInAddBuffer(self.hwi, p, sz) } != 0 {
                    return false;
                }
            }
        }
        true
    }

    fn halt(&mut self) {
        // Stop returns the part-filled buffer; reset returns the unused ones.
        unsafe {
            let _ = win32::waveInStop(self.hwi);
            let _ = win32::waveInReset(self.hwi);
        }
    }
}

// Append captured samples and update the level meter.
fn absorb(state: &Mutex<CaptureState>, slice: &[i16]) {
    let n = slice.len();
    let mut scratch = Vec::with_capacity(n);
    let mut sum_sq = 0.0f32;
    let mut band_energy = [0.0f32; 9];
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[derive(Default)]
    struct Fake {
        /// Filled but not yet read when the shortcut is lifted.
        filled: VecDeque<i16>,
        /// Spoken after the lift, one buffer per wait.
        coming: VecDeque<i16>,
        /// In the buffer the device is still filling.
        partial: Option<i16>,
    }

    impl Input for Fake {
        fn wait(&mut self) {
            self.filled.extend(self.coming.pop_front());
        }
        fn drain(&mut self, _: bool, sink: &mut impl FnMut(&[i16])) -> bool {
            for sample in self.filled.drain(..) {
                sink(&[sample]);
            }
            true
        }
        fn halt(&mut self) {
            self.filled.extend(self.partial.take());
        }
    }

    fn heard(request: u8) -> Vec<i16> {
        let mut input = Fake { filled: [1].into(), coming: [2, 3].into(), partial: Some(4) };
        let mut samples = Vec::new();
        let tail = Duration::from_millis(50);
        assert!(capture(&mut input, &AtomicU8::new(request), tail, |c| samples.extend_from_slice(c)));
        samples
    }

    #[test]
    fn lifting_the_shortcut_keeps_the_last_words() {
        assert_eq!(heard(FINISH), [1, 2, 3, 4]);
    }

    // Draining without requeueing makes no device calls, so the real buffer
    // order can be checked without a microphone.
    #[test]
    fn device_buffers_drain_oldest_first_including_the_part_filled_one() {
        let header = |samples: u32, flags: u32| win32::WAVEHDR {
            lp_data: std::ptr::null_mut(),
            dw_buffer_length: (CHUNK_SAMPLES * 2) as u32,
            dw_bytes_recorded: samples * 2,
            dw_user: 0,
            dw_flags: flags,
            dw_loops: 0,
            lp_next: std::ptr::null_mut(),
            reserved: 0,
        };
        let done = win32::WHDR_DONE;
        let mut input = WaveIn {
            hwi: std::ptr::null_mut(),
            event: std::ptr::null_mut(),
            bufs: (0..4).map(|i| [i; CHUNK_SAMPLES]).collect(),
            // Buffer 2 is oldest; 0 is part-filled and 1 came back empty.
            hdrs: vec![header(1, done), header(0, done), header(2, done), header(2, done)],
            next: 2,
        };
        let mut heard = Vec::new();
        assert!(input.drain(false, &mut |c| heard.extend_from_slice(c)));
        assert_eq!(heard, [2, 2, 3, 3, 0]);
    }

    #[test]
    fn cancel_does_not_wait_for_more_speech() {
        assert_eq!(heard(ABORT), [1, 4]);
    }
}
