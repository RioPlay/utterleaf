//! Hold-to-dictate controller. A backend supplies shortcut edges, the default
//! input, and a stable, directly addressable editor. Only one take can be in
//! flight. The UI thread owns the target and the two-minute recovery slot.
use crate::{
    config,
    ort::ParakeetEngine,
    polish::{CommandKind, PolishOptions, polish_local, prepare_delivery},
    wav::{MAX_CAPTURE_SAMPLES, SAMPLE_RATE},
};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const TAIL: Duration = Duration::from_millis(160);
const LIMIT: Duration = Duration::from_secs((MAX_CAPTURE_SAMPLES / SAMPLE_RATE) as u64);
const RECOVERY: Duration = Duration::from_secs(120);

const ENGINE_WAIT: Duration = Duration::from_secs(60);
const MAX_RETRIES: usize = 2;
const RETRY: Status = Status::Notice("Could not transcribe. Use Retry recording");
const EXPIRED: Status = Status::Notice("Recording expired. Hold to dictate again");

pub trait Capture {
    /// Dropping cancels immediately. On stop, return all remaining input,
    /// marking any incomplete take for manual recovery only.
    fn finish(self) -> (Vec<f32>, bool);
    fn interrupted(&self) -> bool;
}

pub trait Backend {
    type Input: Capture;
    type Target: PartialEq;
    fn begin(&self) -> Result<Self::Input, &'static str>;
    fn focused(&self) -> Option<Self::Target>;
    /// Address the original object directly, even if focus races the write.
    /// Return true only for a verified insertion. Never retry an uncertain write.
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

type Audio = Arc<Vec<f32>>;
type Decoded = Result<String, &'static str>;

struct Worker {
    audio: SyncSender<Audio>,
    thread: Option<JoinHandle<()>>,
    restart: fn() -> Worker,
    results: Receiver<Decoded>,
}

impl Worker {
    fn start() -> Self {
        let (audio, takes) = sync_channel::<Audio>(1);
        let (results_tx, results) = sync_channel(1);
        let handle = thread::spawn(move || {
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
            if results_tx.send(Ok(String::new())).is_err() {
                return;
            }
            while let Ok(samples) = takes.recv() {
                let text = engine
                    .transcribe(&samples)
                    .map(|result| personalize(result.text))
                    .map_err(|_| "Could not transcribe this take");
                if results_tx.send(text).is_err() {
                    break;
                }
            }
        });
        Self {
            audio,
            results,
            thread: Some(handle),
            restart: Self::start,
        }
    }
}

/// Read for every take, so saved preferences apply without reloading the model.
fn personalize(raw: String) -> String {
    let cfg = config::load_config();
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
    clean(raw, &options)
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

struct Take {
    audio: Audio,
    incomplete: bool,
    expires: Instant,
}

enum Phase<B: Backend> {
    Loading(Instant),
    Failed,
    Idle,
    Recording {
        input: B::Input,
        target: Option<B::Target>,
        until: Instant,
        limit: Instant,
    },
    Decoding {
        target: Option<B::Target>,
        take: Take,
        deadline: Instant,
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
    retiring: Option<JoinHandle<()>>,
    retries: VecDeque<Take>,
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
            retiring: None,
            retries: VecDeque::new(),
            phase: Phase::Loading(Instant::now() + ENGINE_WAIT),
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
        } else if let Phase::Recording {
            until,
            limit,
            target,
            ..
        } = &mut self.phase
        {
            // The mic is still running during the tail. Continue this take
            // without extending its hard limit or retargeting earlier words.
            if now < *until {
                *until = *limit;
                if *target != self.backend.focused() {
                    *target = None;
                }
            } else {
                let at_limit = now >= *limit;
                self.finish(now, at_limit);
            }
        } else if matches!(self.phase, Phase::Idle) {
            self.expire_retries(now);
            if self.retries.len() >= MAX_RETRIES {
                self.status = RETRY;
                return;
            }
            let target = self.backend.focused();
            match self.backend.begin() {
                Ok(input) => {
                    self.phase = Phase::Recording {
                        input,
                        target,
                        until: now + LIMIT,
                        limit: now + LIMIT,
                    };
                    self.status = Status::Listening;
                }
                Err(message) => self.status = Status::Notice(message),
            }
        }
    }

    // A system transition can swallow the release and invalidate the editor.
    pub fn interrupt(&mut self, now: Instant) {
        self.held = false;
        match &mut self.phase {
            Phase::Recording { .. } => self.finish(now, true),
            Phase::Decoding { target, .. } => *target = None,
            _ => (),
        }
    }

    fn finish(&mut self, now: Instant, interrupted: bool) {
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
        // Pad once. A retry uses exactly the same samples, without the editor.
        samples.resize(samples.len() + SAMPLE_RATE / 2, 0.);
        self.decode(
            Take {
                audio: Arc::new(samples),
                incomplete: interrupted || incomplete,
                expires: now + RECOVERY,
            },
            target,
            now,
        );
    }

    fn decode(&mut self, take: Take, target: Option<B::Target>, now: Instant) {
        let sent = self.worker.audio.try_send(Arc::clone(&take.audio));
        self.phase = Phase::Decoding {
            take,
            target,
            deadline: now + ENGINE_WAIT,
        };
        self.status = Status::Processing;
        if sent.is_err() {
            self.restart(now);
        }
    }

    fn expire_retries(&mut self, now: Instant) {
        self.retries.retain(|take| now < take.expires);
        if self.retries.is_empty() && self.status == RETRY {
            self.status = EXPIRED;
        }
    }

    pub fn can_retry(&self, now: Instant) -> bool {
        matches!(self.phase, Phase::Idle) && self.retries.iter().any(|take| now < take.expires)
    }

    pub fn retry(&mut self, now: Instant) {
        self.expire_retries(now);
        if matches!(self.phase, Phase::Idle)
            && let Some(take) = self.retries.pop_front()
        {
            self.decode(take, None, now);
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
        self.expire_retries(now);
        if self.retiring.as_ref().is_some_and(JoinHandle::is_finished)
            && let Some(thread) = self.retiring.take()
        {
            let _ = thread.join();
        }
        match &self.phase {
            Phase::Recording {
                until,
                limit,
                input,
                ..
            } if now >= *until || input.interrupted() => {
                let at_limit = now >= *limit;
                self.finish(now, at_limit);
            }
            Phase::Loading(deadline) | Phase::Decoding { deadline, .. } => {
                let late = now >= *deadline;
                match self.worker.results.try_recv() {
                    // The main loop may have slept while the result was queued.
                    // Preserve completed text, but never write late into an editor.
                    Ok(result) => self.complete(result, now),
                    Err(TryRecvError::Empty) if !late => (),
                    Err(_) if matches!(self.phase, Phase::Decoding { .. }) => self.restart(now),
                    Err(TryRecvError::Empty) => {
                        self.fail("Speech engine load timed out. Reopen Utterleaf")
                    }
                    Err(TryRecvError::Disconnected) => {
                        self.fail("Speech engine stopped. Reopen Utterleaf")
                    }
                }
            }
            _ => (),
        }
    }

    // Never reuse the result channel after a timeout. A late result cannot
    // become a later take's text. Bound stuck native calls to one retired worker.
    fn restart(&mut self, now: Instant) {
        self.complete(Err("Speech engine stopped"), now);
        if self.retiring.is_some() {
            self.fail("Speech engine stalled twice. Reopen Utterleaf");
            return;
        }
        let next = (self.worker.restart)();
        self.retiring = std::mem::replace(&mut self.worker, next).thread;
        self.phase = Phase::Loading(now + ENGINE_WAIT);
        self.status = Status::Notice("Transcription stalled. Reloading for Retry recording");
    }

    // Closing both channels releases an idle receiver and any pending send.
    // Never enter an unbounded join while native load, decode or teardown runs.
    pub fn shutdown(self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        let threads = [self.worker.thread, self.retiring];
        drop((self.worker.results, self.worker.audio, self.phase));
        for handle in threads.into_iter().flatten() {
            while !handle.is_finished() {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return false;
                }
                thread::park_timeout(left.min(Duration::from_millis(10)));
            }
            let _ = handle.join();
        }
        true
    }

    fn fail(&mut self, message: &'static str) {
        self.phase = Phase::Failed;
        self.status = Status::Notice(message);
    }

    fn complete(&mut self, result: Decoded, now: Instant) {
        let phase = std::mem::replace(&mut self.phase, Phase::Idle);
        self.status = Status::Ready;
        let Phase::Decoding {
            target,
            take,
            deadline,
        } = phase
        else {
            if let Err(message) = result {
                self.fail(message);
            } else if !self.retries.is_empty() {
                self.status = RETRY;
            }
            return;
        };
        let mut text = match result {
            Err(_) => {
                if now < take.expires {
                    self.retries.push_back(take);
                    self.status = RETRY;
                } else {
                    self.status = EXPIRED;
                }
                return;
            }
            Ok(text) if text.is_empty() => {
                self.status = Status::Notice("No speech recognized");
                return;
            }
            Ok(text) => text,
        };
        let mut delivered_to = None;
        if now < deadline
            && !take.incomplete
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
        if take.incomplete {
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
        switch_on_open: Option<u32>,
        reject: bool,
        writes: RefCell<Vec<(u32, String)>>,
    }

    impl Backend for Fake {
        type Input = Input;
        type Target = u32;
        fn begin(&self) -> Result<Input, &'static str> {
            if self.denied {
                return Err("Allow microphone");
            }
            self.begins.set(self.begins.get() + 1);
            if let Some(next) = self.switch_on_open {
                self.field.set(Some(next));
            }
            Ok(Input(self.interrupted))
        }
        fn focused(&self) -> Option<u32> {
            self.field.get()
        }
        fn insert(&self, target: &u32, text: &str) -> bool {
            self.writes.borrow_mut().push((*target, text.to_owned()));
            !self.reject
        }
    }

    fn replacement() -> Worker {
        let (audio, _takes) = sync_channel(1);
        let (reply, results) = sync_channel(1);
        reply.try_send(Ok(String::new())).unwrap();
        Worker {
            audio,
            results,
            thread: None,
            restart: replacement,
        }
    }

    fn fixture() -> (Dictation<Fake>, Receiver<Audio>, SyncSender<Decoded>) {
        let (audio, takes) = sync_channel(1);
        let (reply, results) = sync_channel(1);
        let mut app = Dictation::with_worker(
            Fake::default(),
            Worker {
                audio,
                results,
                thread: None,
                restart: replacement,
            },
        );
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

    /// Runs itself again with its own data folder, because the folder comes
    /// from the environment that every test shares.
    #[test]
    fn saved_words_apply_to_the_next_take() {
        const NAME: &str = "dictation::tests::saved_words_apply_to_the_next_take";
        const FOLDER: &str = "UTTERLEAF_DATA_DIR";
        let root = std::env::temp_dir().join(format!("utterleaf-words-{}", std::process::id()));
        if std::env::var_os("UTTERLEAF_TEST_CHILD").is_some() {
            assert_eq!(personalize("I like utter leaf".into()), "I like utter leaf.");
            config::save_vocabulary_text("utter leaf = Utterleaf").unwrap();
            assert_eq!(personalize("I like utter leaf".into()), "I like Utterleaf.");
            return;
        }
        std::fs::create_dir_all(&root).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([NAME, "--exact"])
            .env(FOLDER, &root)
            .env("UTTERLEAF_TEST_CHILD", "1")
            .status()
            .unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(status.success());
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
            if app.status() == RETRY {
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

    #[test]
    fn system_interruption_drains_audio_and_never_inserts() {
        let (mut app, takes, reply) = fixture();
        let now = Instant::now();
        app.shortcut(true, now);
        app.interrupt(now);
        assert_eq!(&takes.try_recv().unwrap()[..2], &[0.5, -0.25]);
        reply.try_send(Ok("Interrupted".into())).unwrap();
        app.tick(now);
        assert_eq!(app.status(), Status::Partial);
        assert_eq!(app.last(now), Some("Interrupted"));
        assert!(app.backend.writes.borrow().is_empty());
        app.shortcut(true, now);
        assert_eq!(app.status(), Status::Listening);
    }

    #[test]
    fn another_hold_during_release_keeps_recording_until_the_final_tail() {
        let (mut app, takes, reply) = fixture();
        let now = Instant::now();
        app.shortcut(true, now);
        app.shortcut(false, now);
        app.shortcut(true, now + TAIL / 2);
        app.tick(now + TAIL);
        assert_eq!(app.status(), Status::Listening);
        assert!(takes.try_recv().is_err());
        app.shortcut(false, now + TAIL);
        app.tick(now + TAIL * 2);
        assert!(takes.try_recv().is_ok());
        reply.try_send(Ok("Together".into())).unwrap();
        app.tick(now + TAIL * 2);
        assert_eq!(&*app.backend.writes.borrow(), &[(42, "Together".into())]);
    }

    #[test]
    fn changing_fields_while_opening_the_mic_cannot_redirect_delivery() {
        let (mut app, _takes, reply) = fixture();
        app.backend.switch_on_open = Some(7);
        let now = Instant::now();
        release(&mut app, now);
        reply.try_send(Ok("Private".into())).unwrap();
        app.tick(now + TAIL);
        assert!(app.backend.writes.borrow().is_empty());
        assert_eq!(app.status(), Status::Recover);
    }

    #[test]
    fn stalled_decode_leaves_processing_and_late_results_cannot_insert() {
        let (mut app, takes, reply) = fixture();
        let now = Instant::now();
        release(&mut app, now);
        let _ = takes.try_recv().unwrap();
        app.tick(now + Duration::from_secs(61));
        assert_ne!(app.status(), Status::Processing);
        assert!(reply.try_send(Ok("Stale".into())).is_err());
        let ready = now + Duration::from_secs(62);
        app.tick(ready);
        assert!(app.can_retry(ready));
        app.shortcut(true, ready);
        assert_eq!(app.status(), Status::Listening);
        assert!(app.backend.writes.borrow().is_empty());
    }

    #[test]
    fn failed_decode_offers_an_exact_copy_only_retry() {
        let (mut app, takes, reply) = fixture();
        let now = Instant::now();
        release(&mut app, now);
        let samples = takes.try_recv().unwrap();
        reply.try_send(Err("decode failed")).unwrap();
        app.tick(now + TAIL);
        assert!(matches!(app.status(), Status::Notice(msg) if msg.contains("Retry")));
        assert!(app.can_retry(now + TAIL));
        app.retry(now + TAIL);
        let retried = takes.try_recv().unwrap();
        assert!(Arc::ptr_eq(&samples, &retried));
        reply.try_send(Ok("Recovered".into())).unwrap();
        app.tick(now + TAIL);
        assert_eq!(app.last(now + TAIL), Some("Recovered"));
        assert_eq!(app.status(), Status::Recover);
        assert!(!app.can_retry(now + TAIL));
        assert!(app.backend.writes.borrow().is_empty());
    }

    #[test]
    fn retry_failure_never_extends_audio_expiry() {
        let (mut app, takes, reply) = fixture();
        let now = Instant::now();
        release(&mut app, now);
        let done = now + TAIL;
        let audio = Arc::downgrade(&takes.try_recv().unwrap());
        reply.try_send(Err("failed")).unwrap();
        app.tick(done);
        assert!(audio.upgrade().is_some());
        app.retry(done + RECOVERY / 2);
        drop(takes.try_recv().unwrap());
        reply.try_send(Err("again")).unwrap();
        app.tick(done + RECOVERY / 2);
        app.retry(done + RECOVERY);
        assert!(!app.can_retry(done + RECOVERY));
        assert!(audio.upgrade().is_none());
        assert!(takes.try_recv().is_err());
    }

    #[test]
    fn a_full_retry_queue_refuses_capture_without_overwriting_audio() {
        let (mut app, takes, reply) = fixture();
        let mut now = Instant::now();
        for _ in 0..MAX_RETRIES {
            release(&mut app, now);
            drop(takes.try_recv().unwrap());
            reply.try_send(Err("failed")).unwrap();
            now += TAIL;
            app.tick(now);
        }
        app.shortcut(true, now);
        assert_eq!(app.backend.begins.get() as usize, MAX_RETRIES);
        assert_eq!(app.retries.len(), MAX_RETRIES);
        app.shortcut(false, now);
        app.shortcut(true, now + RECOVERY);
        assert_eq!(app.status(), Status::Listening);
    }

    #[test]
    fn changing_targets_during_a_tail_never_combines_into_either_field() {
        let (mut app, takes, reply) = fixture();
        let now = Instant::now();
        app.shortcut(true, now);
        app.shortcut(false, now);
        app.backend.field.set(Some(7));
        app.shortcut(true, now + TAIL / 2);
        app.shortcut(false, now + TAIL);
        app.tick(now + TAIL * 2);
        drop(takes.try_recv().unwrap());
        app.backend.field.set(Some(42));
        reply.try_send(Ok("Both".into())).unwrap();
        app.tick(now + TAIL * 2);
        assert_eq!(app.status(), Status::Recover);
        assert!(app.backend.writes.borrow().is_empty());
    }

    #[test]
    fn shutdown_closes_channels_and_joins_active_and_retired_workers() {
        let (mut app, takes, reply) = fixture();
        let (done, finished) = sync_channel(2);
        let retired = done.clone();
        app.retiring = Some(thread::spawn(move || retired.send(1).unwrap()));
        app.worker.thread = Some(thread::spawn(move || {
            assert!(takes.recv().is_err());
            assert!(reply.send(Ok("Late".into())).is_err());
            done.send(2).unwrap();
        }));
        assert!(app.shutdown(Duration::from_secs(2)));
        assert_eq!(finished.try_iter().sum::<i32>(), 3);
    }

    #[test]
    fn shutdown_reports_timeout_when_the_worker_cannot_finish() {
        let (mut app, _, _) = fixture();
        let (release, wait) = sync_channel::<()>(0);
        let (finished, done) = sync_channel(1);
        app.worker.thread = Some(thread::spawn(move || {
            let _ = wait.recv();
            finished.send(()).unwrap();
        }));
        let joined = app.shutdown(Duration::ZERO);
        drop(release);
        done.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!joined);
    }

    #[test]
    fn a_queued_result_after_sleep_is_saved_without_an_editor_write() {
        let (mut app, takes, reply) = fixture();
        let now = Instant::now();
        release(&mut app, now);
        drop(takes.try_recv().unwrap());
        app.interrupt(now + TAIL);
        reply.try_send(Ok("Already decoded".into())).unwrap();
        let wake = now + TAIL + ENGINE_WAIT;
        app.tick(wake);
        assert_eq!(app.last(wake), Some("Already decoded"));
        assert_eq!(app.status(), Status::Recover);
        assert!(app.backend.writes.borrow().is_empty());
    }
}
