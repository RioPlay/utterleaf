//! Microphone input through ALSA (alsa/pcm.h). PipeWire and PulseAudio both
//! provide the "default" device, so the desktop's input choice applies unless
//! the user picked a source by name.
use super::microphones;
use crate::{
    dictation::Capture,
    wav::{MAX_CAPTURE_SAMPLES, SAMPLE_RATE},
};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicU32, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

type Pcm = *mut c_void;
const CAPTURE: i32 = 1;
const NONBLOCK: i32 = 1;
const S16_LE: i32 = 2;
const RW_INTERLEAVED: i32 = 3;
const FRAMES: usize = SAMPLE_RATE / 50;
const EAGAIN: i64 = -11;
const ERROR: &str = "Cannot open the microphone";
const MISSING: &str = "The chosen microphone is not connected";

#[link(name = "asound")]
unsafe extern "C" {
    fn snd_pcm_open(pcm: *mut Pcm, name: *const c_char, stream: i32, mode: i32) -> i32;
    fn snd_pcm_set_params(
        pcm: Pcm,
        format: i32,
        access: i32,
        channels: u32,
        rate: u32,
        soft_resample: i32,
        latency_us: u32,
    ) -> i32;
    fn snd_pcm_start(pcm: Pcm) -> i32;
    fn snd_pcm_wait(pcm: Pcm, timeout_ms: i32) -> i32;
    fn snd_pcm_readi(pcm: Pcm, buffer: *mut i16, frames: u64) -> i64;
    fn snd_pcm_close(pcm: Pcm) -> i32;
}

/// Loudness of the newest 20 ms, as f32 bits. Only for the indicator.
static LEVEL: AtomicU32 = AtomicU32::new(0);

/// 0 for silence (-55 dBFS or less) to 1 for loud speech (-10 dBFS).
pub fn level() -> f32 {
    f32::from_bits(LEVEL.load(Ordering::Relaxed))
}

fn loudness(samples: &[i16]) -> f32 {
    let square = |v: &i16| (f32::from(*v) / 32768.).powi(2);
    let mean = samples.iter().map(square).sum::<f32>() / samples.len().max(1) as f32;
    ((10. * mean.max(1e-10).log10() + 55.) / 45.).clamp(0., 1.)
}

/// ALSA devices to try for a source name from the sound server.
fn devices(microphone: &str) -> Option<Vec<CString>> {
    if microphone.is_empty() {
        return Some(vec![c"default".into()]);
    }
    // ALSA reads these as configuration, which could load a library.
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-:+".contains(c);
    if !microphone.chars().all(plain) {
        return None;
    }
    [
        format!("pipewire:NODE=\"{microphone}\""),
        format!("pulse:DEVICE=\"{microphone}\""),
    ]
    .into_iter()
    .map(|name| CString::new(name).ok())
    .collect()
}

struct Device(Pcm);
// A handle may move between threads; only its owner ever calls ALSA with it.
unsafe impl Send for Device {}

impl Device {
    fn open(microphone: &str) -> Result<Self, &'static str> {
        // PipeWire would quietly record from the default input instead.
        if !microphone.is_empty() && !microphones::list().iter().any(|m| m.name == microphone) {
            return Err(MISSING);
        }
        let names = devices(microphone).ok_or(ERROR)?;
        names
            .iter()
            .find_map(|name| Self::try_open(name).ok())
            .ok_or(ERROR)
    }

    fn try_open(name: &CStr) -> Result<Self, &'static str> {
        let mut pcm = ptr::null_mut();
        // The name outlives the call and the handle is owned once the call succeeds.
        unsafe {
            if snd_pcm_open(&mut pcm, name.as_ptr(), CAPTURE, NONBLOCK) < 0 {
                return Err(ERROR);
            }
            let device = Self(pcm);
            if snd_pcm_set_params(
                pcm,
                S16_LE,
                RW_INTERLEAVED,
                1,
                SAMPLE_RATE as u32,
                1,
                200_000,
            ) < 0
                || snd_pcm_start(pcm) < 0
            {
                return Err(ERROR);
            }
            Ok(device)
        }
    }

    /// Frames read, zero when none arrived in time, or None on a device error.
    fn read(&self, buffer: &mut [i16; FRAMES], wait_ms: i32) -> Option<usize> {
        // The buffer holds exactly the requested mono frames.
        let count = unsafe {
            if snd_pcm_wait(self.0, wait_ms) < 0 {
                return None;
            }
            snd_pcm_readi(self.0, buffer.as_mut_ptr(), FRAMES as u64)
        };
        if count == EAGAIN {
            return Some(0);
        }
        // An overrun lost samples. Report it rather than splice around the gap.
        usize::try_from(count).ok().filter(|count| *count <= FRAMES)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // The sole owner closes the live handle once.
        unsafe { snd_pcm_close(self.0) };
    }
}

const RUN: u8 = 0;
const DRAIN: u8 = 1;
const CANCEL: u8 = 2;

struct Shared {
    control: AtomicU8,
    samples: Mutex<Samples>,
}

struct Samples {
    pcm: Vec<f32>,
    heard: Instant,
    interrupted: bool,
}

pub struct Input {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

fn record(device: Device, shared: &Shared) {
    capture(&device, shared);
    LEVEL.store(0, Ordering::Relaxed);
}

fn capture(device: &Device, shared: &Shared) {
    let mut buffer = [0; FRAMES];
    loop {
        let control = shared.control.load(Ordering::Acquire);
        if control == CANCEL {
            return;
        }
        let read = device.read(&mut buffer, if control == DRAIN { 0 } else { 50 });
        let Ok(mut state) = shared.samples.lock() else {
            return;
        };
        match read {
            None => {
                state.interrupted = true;
                return;
            }
            // Draining ends once everything already captured has been read.
            Some(0) if control == DRAIN => return,
            Some(0) => (),
            Some(count) => {
                state.heard = Instant::now();
                LEVEL.store(loudness(&buffer[..count]).to_bits(), Ordering::Relaxed);
                let room = MAX_CAPTURE_SAMPLES - state.pcm.len();
                let samples = buffer[..count.min(room)].iter();
                state.pcm.extend(samples.map(|v| f32::from(*v) / 32768.));
                if state.pcm.len() == MAX_CAPTURE_SAMPLES {
                    state.interrupted = true;
                    return;
                }
            }
        }
    }
}

impl Input {
    /// Record from a source name, or from the system default when it is empty.
    pub fn start(microphone: &str) -> Result<Self, &'static str> {
        let mut pcm = Vec::new();
        pcm.try_reserve_exact(MAX_CAPTURE_SAMPLES + SAMPLE_RATE / 2)
            .map_err(|_| "Not enough memory to record")?;
        let device = Device::open(microphone)?;
        let shared = Arc::new(Shared {
            control: AtomicU8::new(RUN),
            samples: Mutex::new(Samples {
                pcm,
                heard: Instant::now(),
                interrupted: false,
            }),
        });
        let recorder = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("utterleaf-mic".into())
            .spawn(move || record(device, &recorder))
            .map_err(|_| ERROR)?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Joining closes the microphone before the caller continues.
    fn stop(&mut self, how: u8) -> bool {
        self.shared.control.store(how, Ordering::Release);
        self.thread
            .take()
            .is_none_or(|thread| thread.join().is_ok())
    }
}

impl Capture for Input {
    fn interrupted(&self) -> bool {
        let Ok(state) = self.shared.samples.lock() else {
            return true;
        };
        state.interrupted || state.heard.elapsed() > Duration::from_secs(3)
    }

    fn finish(mut self) -> (Vec<f32>, bool) {
        let drained = self.stop(DRAIN);
        let mut state = self
            .shared
            .samples
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (
            std::mem::take(&mut state.pcm),
            !drained || state.interrupted,
        )
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.stop(CANCEL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudness_separates_silence_from_speech() {
        assert_eq!(loudness(&[0; FRAMES]), 0.);
        assert_eq!(loudness(&[20, -20]), 0.);
        let speech = loudness(&[2000, -2000]);
        assert!((0.5..0.9).contains(&speech), "{speech}");
        assert_eq!(loudness(&[i16::MIN; 4]), 1.);
    }

    #[test]
    fn a_microphone_name_cannot_carry_alsa_configuration() {
        assert_eq!(devices("").unwrap(), [CString::from(c"default")]);
        assert!(devices("bluez_input.AA:BB.0").is_some());
        for name in ["x\"}", "a b", "x,SERVER=y", "{type file}", "é"] {
            assert!(devices(name).is_none(), "{name}");
        }
    }

    /// Nothing is opened, whether or not a sound server is running.
    #[test]
    fn a_missing_microphone_never_falls_back_to_the_default() {
        assert_eq!(Input::start("utterleaf.not.there").err(), Some(MISSING));
    }

    /// Opens the "default" ALSA input, so it only runs on request. Point
    /// ALSA_CONFIG_PATH at a file-backed device to avoid a real microphone.
    #[test]
    #[ignore = "records from the default ALSA input"]
    fn capture_returns_samples_and_closes_the_device() {
        let microphone = std::env::var("UTTERLEAF_TEST_MICROPHONE").unwrap_or_default();
        for _ in 0..2 {
            let input = Input::start(&microphone).expect("input");
            thread::sleep(Duration::from_millis(600));
            assert!(!input.interrupted());
            let (samples, incomplete) = input.finish();
            assert!(!incomplete);
            assert!(
                samples.len() >= SAMPLE_RATE / 4,
                "only {} samples",
                samples.len()
            );
            eprintln!(
                "{} samples, peak {}",
                samples.len(),
                samples.iter().fold(0f32, |a, v| a.max(v.abs()))
            );
        }
        drop(Input::start(&microphone).expect("reopen after cancel"));
    }
}
