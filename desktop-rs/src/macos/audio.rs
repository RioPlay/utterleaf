//! AudioToolbox/AudioQueue.h and CoreAudioTypes/CoreAudioBaseTypes.h.
//! The queue owns four 20 ms buffers and runs callbacks on its own thread.
use super::Id;
use crate::{
    dictation::Capture,
    wav::{MAX_CAPTURE_SAMPLES, SAMPLE_RATE},
};
use std::{
    ptr,
    sync::Mutex,
    time::{Duration, Instant},
};

const BYTES: u32 = 640;
const ERROR: &str = "Cannot open the default microphone";

#[repr(C)]
struct Format {
    rate: f64,
    id: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits_per_channel: u32,
    reserved: u32,
}

#[repr(C)]
struct Buffer {
    capacity: u32,
    data: *const u8,
    bytes: u32,
    user: Id,
    packet_capacity: u32,
    packets: Id,
    count: u32,
}

type Callback = extern "C" fn(Id, Id, *mut Buffer, Id, u32, Id);

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioQueueNewInput(
        format: *const Format,
        callback: Callback,
        context: Id,
        run_loop: Id,
        mode: Id,
        flags: u32,
        queue: *mut Id,
    ) -> i32;
    fn AudioQueueAllocateBuffer(queue: Id, bytes: u32, buffer: *mut *mut Buffer) -> i32;
    fn AudioQueueEnqueueBuffer(queue: Id, buffer: *mut Buffer, count: u32, packets: Id) -> i32;
    fn AudioQueueStart(queue: Id, start_time: Id) -> i32;
    fn AudioQueueStop(queue: Id, immediate: u8) -> i32;
    fn AudioQueueGetProperty(queue: Id, property: u32, data: Id, size: *mut u32) -> i32;
    fn AudioQueueDispose(queue: Id, immediate: u8) -> i32;
}

struct Samples {
    pcm: Vec<f32>,
    last_buffer: Instant,
    draining: bool,
    interrupted: bool,
}

extern "C" fn received(context: Id, queue: Id, buffer: *mut Buffer, _: Id, _: u32, _: Id) {
    // Queue borrows the boxed mutex until synchronous disposal. The buffer
    // belongs to this callback until re-enqueued. Never retain its data.
    let state = unsafe { &*context.cast::<Mutex<Samples>>() };
    let Ok(mut state) = state.lock() else { return };
    // AudioQueue supplies a non-null buffer with the requested PCM format.
    let b = unsafe { &*buffer };
    if b.bytes > b.capacity || b.bytes > BYTES || !b.bytes.is_multiple_of(2) || b.data.is_null() {
        state.interrupted = true;
        return;
    }
    // The size was checked against both the allocation and our format.
    let bytes = unsafe { std::slice::from_raw_parts(b.data, b.bytes as usize) };
    if !bytes.is_empty() {
        state.last_buffer = Instant::now();
    }
    let room = MAX_CAPTURE_SAMPLES - state.pcm.len();
    state.pcm.extend(
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .take(room)
            .map(|v| f32::from(i16::from_le_bytes(*v)) / 32768.),
    );
    if state.pcm.len() == MAX_CAPTURE_SAMPLES {
        state.interrupted = true;
    }
    if !state.interrupted && !state.draining {
        // PCM has no packet descriptions. Serialize requeue with the stop flag.
        state.interrupted =
            unsafe { AudioQueueEnqueueBuffer(queue, buffer, 0, ptr::null_mut()) } != 0;
    }
}

pub struct Input {
    queue: Id,
    samples: Box<Mutex<Samples>>,
}

impl Input {
    pub fn start() -> Result<Self, &'static str> {
        let format = Format {
            rate: SAMPLE_RATE as f64,
            id: u32::from_be_bytes(*b"lpcm"),
            flags: (1 << 2) | (1 << 3), // signed integer, packed
            bytes_per_packet: 2,
            frames_per_packet: 1,
            bytes_per_frame: 2,
            channels: 1,
            bits_per_channel: 16,
            reserved: 0,
        };
        // Keep allocation and copying of a growing buffer off the audio thread.
        let mut pcm = Vec::new();
        pcm.try_reserve_exact(MAX_CAPTURE_SAMPLES + SAMPLE_RATE / 2)
            .map_err(|_| "Not enough memory to record")?;
        let samples = Box::new(Mutex::new(Samples {
            pcm,
            last_buffer: Instant::now(),
            draining: false,
            interrupted: false,
        }));
        let context = ptr::from_ref(&*samples).cast_mut().cast();
        let mut queue = ptr::null_mut();
        // The box never moves. Once created, Input disposes the queue on
        // every exit, including partial allocation and start failures.
        unsafe {
            if AudioQueueNewInput(
                &format,
                received,
                context,
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                &mut queue,
            ) != 0
            {
                return Err(ERROR);
            }
            let input = Self { queue, samples };
            for _ in 0..4 {
                let mut buffer = ptr::null_mut();
                if AudioQueueAllocateBuffer(queue, BYTES, &mut buffer) != 0
                    || AudioQueueEnqueueBuffer(queue, buffer, 0, ptr::null_mut()) != 0
                {
                    return Err(ERROR);
                }
            }
            if AudioQueueStart(queue, ptr::null_mut()) != 0 {
                return Err(ERROR);
            }
            Ok(input)
        }
    }

    fn drain(&self) -> bool {
        let Ok(mut state) = self.samples.lock() else {
            return false;
        };
        state.draining = true;
        drop(state);
        // Non-immediate stop keeps callbacks alive for pending input. Never
        // hold the samples lock while waiting for AudioToolbox to finish.
        unsafe {
            if AudioQueueStop(self.queue, 0) != 0 {
                return false;
            }
            for _ in 0..100 {
                let mut running = 1u32;
                let mut size = 4;
                if AudioQueueGetProperty(
                    self.queue,
                    u32::from_be_bytes(*b"aqrn"),
                    ptr::from_mut(&mut running).cast(),
                    &mut size,
                ) != 0
                    || size != 4
                {
                    return false;
                }
                if running == 0 {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        false
    }

    fn dispose(&mut self) {
        if !self.queue.is_null() {
            // Synchronous disposal fences the last callback before freeing its
            // context. If the OS refuses disposal we cannot safely keep running.
            if unsafe { AudioQueueDispose(self.queue, 1) } != 0 {
                std::process::abort();
            }
            self.queue = ptr::null_mut();
        }
    }
}

impl Capture for Input {
    fn interrupted(&self) -> bool {
        let Ok(mut state) = self.samples.lock() else {
            return true;
        };
        if state.last_buffer.elapsed() > Duration::from_secs(3) {
            state.interrupted = true;
        }
        state.interrupted
    }

    fn finish(mut self) -> (Vec<f32>, bool) {
        let drained = self.drain();
        self.dispose();
        let state = self.samples.get_mut().unwrap_or_else(|e| e.into_inner());
        (
            std::mem::take(&mut state.pcm),
            !drained || state.interrupted,
        )
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.dispose();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drain_keeps_partial_pcm_in_order_and_rejects_invalid_sizes() {
        let samples = Mutex::new(Samples {
            pcm: vec![0.25],
            last_buffer: Instant::now(),
            draining: true, // never re-enqueue on a real audio device
            interrupted: false,
        });
        let context = ptr::from_ref(&samples).cast_mut().cast();
        let bytes = [0u8, 128, 0, 64, 0, 32];
        let mut buffer = Buffer {
            capacity: 6,
            data: bytes.as_ptr(),
            bytes: 4,
            user: ptr::null_mut(),
            packet_capacity: 0,
            packets: ptr::null_mut(),
            count: 0,
        };
        let mut feed = |size| {
            buffer.bytes = size;
            received(
                context,
                ptr::null_mut(),
                &mut buffer,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
            );
        };
        feed(4);
        assert!(!samples.lock().unwrap().interrupted);
        feed(8);
        let samples = samples.into_inner().unwrap();
        assert!(samples.interrupted);
        assert_eq!(samples.pcm, [0.25, -1.0, 0.5]);
    }
}
