//! Hold-to-dictate controller. A backend supplies shortcut edges, the default
//! input, and a stable, directly addressable editor. Only one take can be in
//! flight. The UI thread owns the target and the two-minute recovery slot.
use crate::{
    config,
    ort::ParakeetEngine,
    polish::{CommandKind, PolishOptions, polish_local, prepare_delivery},
    wav::{MAX_CAPTURE_SAMPLES, SAMPLE_RATE},
};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

const TAIL: Duration = Duration::from_millis(160);
const LIMIT: Duration = Duration::from_secs((MAX_CAPTURE_SAMPLES / SAMPLE_RATE) as u64);
const RECOVERY: Duration = Duration::from_secs(120);

pub trait Capture {
    /// Dropping cancels immediately. On stop, return all remaining input,
    /// marking any incomplete take for manual recovery only.
    fn finish(self) -> (Vec<f32>, bool);
    fn interrupted(&self) -> bool;
}

pub trait Backend {
    type Input: Capture;
    type Target: PartialEq;
    fn begin(&self) -> Result<(Self::Input, Option<Self::Target>), &'static str>;
    fn focused(&self) -> Option<Self::Target>;
    /// Address the original object directly, even if focus races the write.
    fn insert(&self, target: &Self::Target, text: &str) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Loading,
    Ready,
    Listening,
    Processing,
    Recover,
    Partial,
    Notice(&'static str),
}

type Decoded = Result<String, &'static str>;

struct Worker {
    audio: SyncSender<Vec<f32>>,
    results: Receiver<Decoded>,
}

impl Worker {
    fn start() -> Self {
        let (audio, takes) = sync_channel::<Vec<f32>>(1);
        let (results_tx, results) = sync_channel(1);
        std::thread::spawn(move || {
            let cfg = config::load_config();
            let engine = match ParakeetEngine::load(&cfg.model, &cfg.ort_path) {
                Ok(engine) => engine,
                Err(e) => {
                    let message = if e.starts_with("Model missing or invalid") {
                        if cfg.model == "parakeet-v3" {
                            "Install the verified Parakeet v3 pack and reopen"
                        } else {
                            "Install the verified Parakeet v2 pack and reopen"
                        }
                    } else {
                        "Check the ONNX Runtime library and reopen"
                    };
                    let _ = results_tx.send(Err(message));
                    return;
                }
            };
            let vocab = config::parse_vocabulary(&config::load_vocabulary_text());
            let snippets = config::parse_snippets(&config::load_snippets_text());
            let options = PolishOptions {
                vocab: &vocab,
                snippets: &snippets,
                text_cleanup: cfg.text_cleanup,
                remove_fillers: cfg.remove_fillers,
                fix_corrections: cfg.fix_corrections,
                output_format: &cfg.output_format,
                ..Default::default()
            };
            if results_tx.send(Ok(String::new())).is_err() {
                return;
            }
            while let Ok(samples) = takes.recv() {
                let text = engine
                    .transcribe(&samples)
                    .map(|result| clean(result.text, &options))
                    .map_err(|_| "Could not transcribe this take");
                if results_tx.send(text).is_err() {
                    break;
                }
            }
        });
        Self { audio, results }
    }
}

// A release-only backend never edits earlier takes. Preserve spoken edit
// commands literally instead of deleting words or losing their arguments.
fn clean(raw: String, options: &PolishOptions<'_>) -> String {
    let result = polish_local(&raw, options);
    if result.text.is_empty()
        || matches!(
            result.command,
            CommandKind::Discard | CommandKind::ReplaceLast | CommandKind::CorrectLast { .. }
        )
    {
        raw
    } else {
        result.text
    }
}

enum Phase<B: Backend> {
    Loading,
    Failed,
    Idle,
    Recording {
        input: B::Input,
        target: Option<B::Target>,
        until: Instant,
    },
    Decoding {
        target: Option<B::Target>,
        incomplete: bool,
    },
}

struct Last<T> {
    text: String,
    delivered_to: Option<T>,
    expires: Instant,
}

pub struct Dictation<B: Backend> {
    backend: B,
    worker: Worker,
    phase: Phase<B>,
    held: bool,
    last: Option<Last<B::Target>>,
    status: Status,
}

impl<B: Backend> Dictation<B> {
    pub fn new(backend: B) -> Self {
        Self::with_worker(backend, Worker::start())
    }

    fn with_worker(backend: B, worker: Worker) -> Self {
        Self {
            backend,
            worker,
            phase: Phase::Loading,
            held: false,
            last: None,
            status: Status::Loading,
        }
    }

    pub fn status(&self) -> Status {
        self.status
    }

    pub fn last(&self, now: Instant) -> Option<&str> {
        self.last
            .as_ref()
            .filter(|l| now < l.expires)
            .map(|l| l.text.as_str())
    }

    pub fn shortcut(&mut self, down: bool, now: Instant) {
        if self.held == down {
            return;
        }
        self.held = down;
        if !down {
            if let Phase::Recording { until, .. } = &mut self.phase {
                *until = (*until).min(now + TAIL);
            }
        } else if matches!(self.phase, Phase::Idle) {
            match self.backend.begin() {
                Ok((input, target)) => {
                    self.phase = Phase::Recording {
                        input,
                        target,
                        until: now + LIMIT,
                    };
                    self.status = Status::Listening;
                }
                Err(message) => self.status = Status::Notice(message),
            }
        }
    }

    pub fn cancel(&mut self) {
        if matches!(self.phase, Phase::Recording { .. }) {
            self.phase = Phase::Idle;
            self.status = Status::Ready;
        }
    }

    pub fn tick(&mut self, now: Instant) {
        if self.last.is_some() && self.last(now).is_none() {
            self.last = None;
            if matches!(self.status, Status::Recover | Status::Partial) {
                self.status = Status::Ready;
            }
        }
        match &self.phase {
            Phase::Recording { until, input, .. } if now >= *until || input.interrupted() => {
                let Phase::Recording { input, target, .. } =
                    std::mem::replace(&mut self.phase, Phase::Idle)
                else {
                    return;
                };
                let (mut samples, incomplete) = input.finish();
                if samples.is_empty() || samples.len() > MAX_CAPTURE_SAMPLES {
                    self.status = Status::Notice("Check the default microphone");
                    return;
                }
                // Match Windows release decoding, including silence after the last word.
                samples.resize(samples.len() + SAMPLE_RATE / 2, 0.);
                if self.worker.audio.try_send(samples).is_err() {
                    self.fail("Speech engine stopped. Reopen Utterleaf");
                    return;
                }
                self.phase = Phase::Decoding {
                    target,
                    incomplete: incomplete || self.held,
                };
                self.status = Status::Processing;
            }
            Phase::Loading | Phase::Decoding { .. } => match self.worker.results.try_recv() {
                Ok(result) => self.complete(result, now),
                Err(TryRecvError::Empty) => (),
                Err(TryRecvError::Disconnected) => {
                    self.fail("Speech engine stopped. Reopen Utterleaf")
                }
            },
            _ => (),
        }
    }

    fn fail(&mut self, message: &'static str) {
        self.phase = Phase::Failed;
        self.status = Status::Notice(message);
    }

    fn complete(&mut self, result: Decoded, now: Instant) {
        let phase = std::mem::replace(&mut self.phase, Phase::Idle);
        self.status = Status::Ready;
        let Phase::Decoding { target, incomplete } = phase else {
            if let Err(message) = result {
                self.fail(message);
            }
            return;
        };
        let mut text = match result {
            Err(message) => {
                self.status = Status::Notice(message);
                return;
            }
            Ok(text) if text.is_empty() => {
                self.status = Status::Notice("No speech recognized");
                return;
            }
            Ok(text) => text,
        };
        let mut delivered_to = None;
        if !incomplete
            && let Some(original) = target
            && self.backend.focused().as_ref() == Some(&original)
        {
            let space = self.last.as_ref().is_some_and(|previous| {
                previous.delivered_to.as_ref() == Some(&original)
                    && !previous.text.ends_with([' ', '\n'])
            });
            text = prepare_delivery(&text, &CommandKind::None, space);
            if self.backend.insert(&original, &text) {
                delivered_to = Some(original);
            }
        }
        if incomplete {
            self.status = Status::Partial;
        } else if delivered_to.is_none() {
            self.status = Status::Recover;
        }
        self.last = Some(Last {
            text,
            delivered_to,
            expires: now + RECOVERY,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    struct Input(bool);
    impl Capture for Input {
        fn interrupted(&self) -> bool {
            self.0
        }
        fn finish(self) -> (Vec<f32>, bool) {
            (vec![0.5, -0.25], self.0)
        }
    }

    #[derive(Default)]
    struct Fake {
        field: Cell<Option<u32>>,
        begins: Cell<u32>,
        interrupted: bool,
        denied: bool,
        reject: bool,
        writes: RefCell<Vec<(u32, String)>>,
    }

    impl Backend for Fake {
        type Input = Input;
        type Target = u32;
        fn begin(&self) -> Result<(Input, Option<u32>), &'static str> {
            if self.denied {
                return Err("Allow microphone");
            }
            self.begins.set(self.begins.get() + 1);
            Ok((Input(self.interrupted), self.focused()))
        }
        fn focused(&self) -> Option<u32> {
            self.field.get()
        }
        fn insert(&self, target: &u32, text: &str) -> bool {
            self.writes.borrow_mut().push((*target, text.to_owned()));
            !self.reject
        }
    }

    fn fixture() -> (Dictation<Fake>, Receiver<Vec<f32>>, SyncSender<Decoded>) {
        let (audio, takes) = sync_channel(1);
        let (reply, results) = sync_channel(1);
        let mut app = Dictation::with_worker(Fake::default(), Worker { audio, results });
        app.backend.field.set(Some(42));
        reply.try_send(Ok(String::new())).unwrap();
        app.tick(Instant::now());
        (app, takes, reply)
    }

    fn release(app: &mut Dictation<Fake>, at: Instant) {
        app.shortcut(true, at);
        app.shortcut(false, at);
        app.tick(at + TAIL);
        assert_eq!(app.status(), Status::Processing);
    }

    #[test]
    fn one_take_keeps_the_tail_and_ignores_repeats_and_overlapping_holds() {
        let (mut app, takes, reply) = fixture();
        let now = Instant::now();
        app.shortcut(true, now);
        app.shortcut(true, now);
        app.shortcut(false, now);
        app.tick(now + TAIL - Duration::from_millis(1));
        assert!(takes.try_recv().is_err());
        app.tick(now + TAIL);
        let samples = takes.try_recv().unwrap();
        assert_eq!(&samples[..2], &[0.5, -0.25]);
        assert_eq!(samples.len(), 2 + SAMPLE_RATE / 2);
        assert!(samples[2..].iter().all(|s| *s == 0.0));
        app.shortcut(true, now + TAIL);
        reply.try_send(Ok("Café 🚀".into())).unwrap();
        app.tick(now + TAIL);
        app.shortcut(true, now + TAIL);
        assert_eq!(app.backend.begins.get(), 1);
        assert_eq!(
            app.backend.writes.borrow().as_slice(),
            &[(42, "Café 🚀".into())]
        );
        assert_eq!(app.status(), Status::Ready);
    }

    #[test]
    fn only_the_original_field_can_receive_a_single_write() {
        for (before, after, reject, writes) in [
            (Some(42), Some(7), false, 0),
            (None, Some(7), false, 0),
            (Some(42), None, false, 0),
            (Some(42), Some(42), true, 1),
        ] {
            let (mut app, _takes, reply) = fixture();
            let now = Instant::now();
            app.backend.field.set(before);
            app.backend.reject = reject;
            release(&mut app, now);
            app.backend.field.set(after);
            reply.try_send(Ok("Private".into())).unwrap();
            let done = now + TAIL;
            app.tick(done);
            assert_eq!(app.status(), Status::Recover);
            assert_eq!(app.last(done), Some("Private"));
            app.backend.field.set(before);
            app.tick(done + RECOVERY);
            assert_eq!(app.backend.writes.borrow().len(), writes);
            assert!(app.last(done + RECOVERY).is_none());
            assert!(app.last.is_none());
        }
    }

    #[test]
    fn interrupted_or_overlong_input_is_recovery_only() {
        for interrupted in [false, true] {
            let (mut app, takes, reply) = fixture();
            app.backend.interrupted = interrupted;
            let now = Instant::now();
            app.shortcut(true, now);
            let end = if interrupted { now } else { now + LIMIT };
            app.tick(end);
            assert!(takes.try_recv().is_ok());
            reply.try_send(Ok("Incomplete".into())).unwrap();
            app.tick(end);
            assert!(app.backend.writes.borrow().is_empty());
            assert_eq!(app.last(end), Some("Incomplete"));
            assert_eq!(app.status(), Status::Partial);
        }
    }

    #[test]
    fn permission_change_and_cancel_require_a_fresh_press() {
        let (mut app, takes, _) = fixture();
        let now = Instant::now();
        app.backend.denied = true;
        app.shortcut(true, now);
        assert_eq!(app.status(), Status::Notice("Allow microphone"));
        app.backend.denied = false;
        app.shortcut(true, now);
        assert_eq!(app.backend.begins.get(), 0);
        app.shortcut(false, now);
        app.shortcut(true, now);
        assert_eq!(app.status(), Status::Listening);
        app.cancel();
        app.shortcut(false, now);
        app.tick(now + TAIL);
        assert_eq!(app.status(), Status::Ready);
        assert!(takes.try_recv().is_err());
    }

    #[test]
    fn decode_failure_keeps_last_delivery_and_next_take_can_succeed() {
        let (mut app, takes, reply) = fixture();
        let mut now = Instant::now();
        for result in [
            Ok("First.".into()),
            Err("decode failed"),
            Ok("Next.".into()),
        ] {
            release(&mut app, now);
            takes.try_recv().unwrap();
            reply.try_send(result).unwrap();
            now += TAIL;
            app.tick(now);
            if app.status() == Status::Notice("decode failed") {
                assert_eq!(app.last(now), Some("First."));
            }
        }
        assert_eq!(
            app.backend.writes.borrow().as_slice(),
            &[(42, "First.".into()), (42, " Next.".into())]
        );
    }

    #[test]
    fn release_only_commands_do_not_erase_the_take() {
        assert_eq!(
            clean("scratch that".into(), &PolishOptions::default()),
            "scratch that"
        );
    }
}
