//! Linux tray app. Desktop integration uses only open standards, so the
//! same binary serves every Wayland desktop that provides them.
use crate::{
    config,
    dictation::{Backend, Dictation, Status},
};
use dbus::{Bus, Value};
use link::{MODELS, Pack, ToApp, ToWindow};
use overlay::{Look, Overlay};
use portal::{Event, Portal};
use press::{Act, Press};
use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
    sync::mpsc::{Receiver, TryRecvError, channel},
    time::{Duration, Instant},
};
use tray::{Action, Entry, Icon, Tray, View};
use window::Window;

pub mod audio;
mod clipboard;
mod dbus;
pub mod launcher;
pub mod link;
pub mod microphones;
pub mod model;
mod overlay;
mod portal;
mod press;
pub mod sha256;
mod tray;
mod wayland;
pub mod window;

pub const APP: &str = "org.utterleaf.Utterleaf";
const OBJECT: &str = "/org/utterleaf/Utterleaf";
const APPLICATION: &str = "org.freedesktop.Application";
const ACTIVE: Duration = Duration::from_millis(40);
const QUIET: Duration = Duration::from_secs(1);

#[derive(Clone, Default)]
struct Linux {
    /// Whether the latest dictation reached the clipboard.
    copied: Rc<Cell<bool>>,
    /// A source name, or empty for the system default.
    microphone: Rc<RefCell<String>>,
}

/// Wayland does not reveal which window is focused, and nothing here needs it.
#[derive(PartialEq)]
struct Anywhere;

impl Backend for Linux {
    type Input = audio::Input;
    type Target = Anywhere;

    fn begin(&self) -> Result<Self::Input, &'static str> {
        self.copied.set(false);
        audio::Input::start(&self.microphone.borrow())
    }

    fn focused(&self) -> Option<Anywhere> {
        Some(Anywhere)
    }

    /// Copies the text. Always false, because pasting is left to the user.
    fn insert(&self, _: &Anywhere, text: &str) -> bool {
        self.copied.set(copy(text));
        false
    }
}

fn copy(text: &str) -> bool {
    clipboard::copy(text)
        .inspect_err(|error| eprintln!("Clipboard: {error}"))
        .is_ok()
}

const COPIED: &str = "Copied. Press Ctrl+V to paste";
const NOT_COPIED: &str = "Could not copy. Try Copy last dictation";

/// What the indicator shows. It never contains dictated text.
fn look(status: Status, model: Pack, copied: bool, tap: bool, note: Option<bool>) -> Look {
    match (note, status) {
        (Some(true), _) => Look::Done(COPIED),
        (Some(false), _) => Look::Failed(NOT_COPIED),
        (_, Status::Listening) if tap => {
            Look::Listening("Listening. Press the shortcut again to finish")
        }
        (_, Status::Listening) => Look::Listening("Listening. Release to finish"),
        (_, Status::Processing) => Look::Processing,
        (_, Status::Recover) if copied => Look::Done(COPIED),
        (_, Status::Recover) => Look::Failed(NOT_COPIED),
        (_, Status::Partial) => {
            Look::Failed("Interrupted. Copy the partial text from the tray menu")
        }
        (_, Status::Notice(_)) if model != Pack::Present => {
            Look::Failed("Download the speech model from the tray menu first")
        }
        (_, Status::Notice(message)) => Look::Failed(message),
        (_, Status::Ready | Status::Loading) => Look::Hidden,
    }
}

fn view(
    session: &Dictation<Linux>,
    portal: &Portal,
    press: &Press,
    model: Pack,
    copied: bool,
    note: Option<bool>,
) -> View {
    let now = Instant::now();
    let status = session.status();
    let trigger = portal.trigger.as_deref();
    let tap_only = trigger.is_some_and(press::modifiers_only);
    let (icon, detail) = match (status, model) {
        (Status::Listening, _) if tap_only || press.locked() => (
            Icon::Listening,
            "Listening. Press the shortcut again to finish",
        ),
        (Status::Listening, _) => (Icon::Listening, "Listening. Release to transcribe"),
        (Status::Processing, _) => (Icon::Processing, "Transcribing locally"),
        (_, Pack::Downloading(_)) => (
            Icon::Processing,
            "Downloading the speech model (about 670 MB)",
        ),
        (_, Pack::Failed) => (Icon::Error, "Speech model download failed. Try again"),
        (_, Pack::Missing) => (Icon::Error, "Download the speech model to begin"),
        _ if portal.problem.is_some() => (Icon::Error, portal.problem.unwrap_or_default()),
        (Status::Loading, _) => (Icon::Processing, "Checking local speech model"),
        (Status::Recover, _) if copied => (Icon::Ready, COPIED),
        (Status::Recover, _) => (Icon::Error, NOT_COPIED),
        (Status::Partial, _) => (
            Icon::Error,
            "Recording interrupted. Copy and review partial text",
        ),
        (Status::Notice(message), _) => (Icon::Error, message),
        (Status::Ready, _) => (Icon::Ready, "Ready"),
    };
    let detail = note.map_or(detail, |copied| if copied { COPIED } else { NOT_COPIED });
    let mut entries = vec![Entry {
        label: detail.into(),
        action: None,
    }];
    if let Some(keys) = trigger {
        let label = if tap_only {
            format!("Tap {keys} to start and finish")
        } else {
            format!("Hold {keys}, or tap to start and finish")
        };
        entries.push(Entry {
            label,
            action: None,
        });
    }
    let mut add = |shown: bool, label: &str, action| {
        if shown {
            entries.push(Entry {
                label: label.into(),
                action: Some(action),
            });
        }
    };
    add(
        status == Status::Listening,
        "Cancel recording",
        Action::Cancel,
    );
    add(
        session.last(now).is_some(),
        "Copy last dictation",
        Action::Copy,
    );
    add(session.can_retry(now), "Retry recording", Action::Retry);
    add(
        matches!(model, Pack::Missing | Pack::Failed),
        "Download speech model (about 670 MB)",
        Action::Model,
    );
    add(true, "Settings…", Action::Settings);
    add(true, "Change shortcut…", Action::Shortcut);
    add(true, "Quit Utterleaf", Action::Quit);
    View {
        icon,
        title: detail.into(),
        entries,
    }
}

/// The one download that may run at a time.
#[derive(Default)]
struct Download {
    /// An index into `MODELS`, and the result to come.
    running: Option<(usize, Receiver<bool>)>,
    failed: [bool; 2],
}

impl Download {
    fn start(&mut self, at: usize) {
        if self.running.is_some() {
            return;
        }
        let (done, result) = channel();
        std::thread::spawn(move || {
            let installed = model::install(MODELS[at]).inspect_err(|e| eprintln!("{e}"));
            let _ = done.send(installed.is_ok());
        });
        self.failed[at] = false;
        self.running = Some((at, result));
    }

    /// The model that just finished installing.
    fn finished(&mut self) -> Option<usize> {
        let (at, result) = self.running.as_ref()?;
        let (at, ok) = match result.try_recv() {
            Ok(ok) => (*at, ok),
            Err(TryRecvError::Disconnected) => (*at, false),
            Err(TryRecvError::Empty) => return None,
        };
        self.running = None;
        self.failed[at] = !ok;
        ok.then_some(at)
    }

    fn packs(&self) -> [Pack; 2] {
        std::array::from_fn(|at| match &self.running {
            Some((running, _)) if *running == at => Pack::Downloading(model::progress(MODELS[at])),
            _ if self.failed[at] => Pack::Failed,
            _ if model::installed(MODELS[at]) => Pack::Present,
            _ => Pack::Missing,
        })
    }
}

fn unusable(status: Status) -> bool {
    matches!(status, Status::Notice(why) if why.starts_with("Install the verified"))
}

fn index(model: &str) -> usize {
    MODELS.iter().position(|m| *m == model).unwrap_or(0)
}

/// `--background` keeps the window closed, for starting at login.
pub fn run(args: &[String]) -> i32 {
    let background = args.iter().any(|arg| arg == launcher::BACKGROUND);
    match start(background) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("Utterleaf: {error}");
            1
        }
    }
}

/// Ask the copy that is already running to show its window.
fn activate(bus: &mut Bus, token: &str) -> io::Result<()> {
    let data = dbus::dict([("activation-token", token.into())]);
    bus.call(APP, OBJECT, APPLICATION, "Activate", vec![data])
        .map(drop)
}

fn start(background: bool) -> io::Result<()> {
    let mut token = std::env::var(window::TOKEN).unwrap_or_default();
    let mut bus = Bus::session()?;
    const DO_NOT_QUEUE: u32 = 4;
    let claimed = bus.bus_call("RequestName", vec![APP.into(), DO_NOT_QUEUE.into()])?;
    if claimed.first().and_then(Value::u32) != Some(1) {
        return if background {
            Ok(())
        } else {
            activate(&mut bus, &token)
        };
    }
    if let Err(error) = launcher::install() {
        eprintln!("Could not install the launcher: {error}");
    }
    for name in [tray::WATCHER, portal::SERVICE] {
        bus.watch(&format!(
            "sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{name}'"
        ))?;
    }
    for lock in ["org.freedesktop.ScreenSaver", "org.gnome.ScreenSaver"] {
        bus.watch(&format!("interface='{lock}',member='ActiveChanged'"))?;
    }
    let mut tray = Tray::new();
    if !tray.register(&mut bus)? {
        eprintln!("No system tray found. On GNOME, enable the AppIndicator extension.");
    }
    let mut config = config::load_config();
    let mut portal = Portal::new(APP);
    portal.start(&mut bus)?;
    let backend = Linux::default();
    backend.microphone.replace(config.microphone.clone());
    let mut session = Dictation::new(backend.clone());
    let mut download = Download::default();
    let (mut window, mut open) = (None::<Window>, !background);
    // Preferences were saved and wait for the current take to end.
    let mut saved = false;
    let mut note = None;
    let mut press = Press::new(&config.mode);
    let mut overlay = Overlay::new(config.indicator);
    // Stay hidden until the user does something, and repeat a message when
    // another attempt fails the same way.
    let (mut used, mut shown) = (false, None);
    let result = loop {
        let mut packs = download.packs();
        let model = &mut packs[index(&config.model)];
        // Files that are there but fail verification can be downloaded again.
        if *model == Pack::Present && unusable(session.status()) {
            *model = Pack::Failed;
        }
        let model = *model;
        let copied = backend.copied.get();
        if std::mem::take(&mut open) {
            match &mut window {
                Some(window) => window.present(&token),
                None => match Window::open(&token) {
                    Ok(opened) => window = Some(opened),
                    Err(error) => eprintln!("Settings window: {error}"),
                },
            }
            token.clear();
        }
        if let Some(window) = &mut window {
            window.show(ToWindow::State {
                keys: portal.trigger.clone().unwrap_or_default(),
                problem: portal.problem.unwrap_or_default().into(),
                packs,
            });
        }
        let view = view(&session, &portal, &press, model, copied, note);
        if let Err(error) = tray.show(&mut bus, view) {
            break Err(error);
        }
        let keys = portal.trigger.as_deref();
        let tap = press.locked() || keys.is_some_and(press::modifiers_only);
        let look = look(session.status(), model, copied, tap, note);
        if used && shown.as_ref() != Some(&look) {
            overlay.show(look.clone());
            shown = Some(look);
        }
        let active = matches!(
            session.status(),
            Status::Listening | Status::Processing | Status::Loading
        ) || window.is_some();
        let deadline = Instant::now() + if active { ACTIVE } else { QUIET };
        let (event, action) = match step(&mut bus, &mut portal, &mut tray, deadline) {
            Ok(step) => step,
            Err(error) => break Err(error),
        };
        let now = Instant::now();
        match event {
            Some(Event::Shortcut(down)) => {
                note = None;
                match press.edge(down, session.status() == Status::Listening, now) {
                    Some(Act::Start) => {
                        // Clear a press that could not start a recording.
                        session.shortcut(false, now);
                        session.shortcut(true, now);
                        (used, shown) = (true, None);
                    }
                    Some(Act::Finish) => session.shortcut(false, now),
                    None => (),
                }
            }
            Some(Event::Lost) => {
                press.reset();
                session.interrupt(now);
            }
            None => (),
        }
        if action.is_some() {
            note = None;
        }
        let asked = match action {
            Some(Action::Settings) => {
                token = std::mem::take(&mut tray.token);
                open = true;
                Ok(())
            }
            Some(Action::Cancel) => {
                press.reset();
                session.cancel();
                Ok(())
            }
            Some(Action::Retry) => {
                session.retry(now);
                Ok(())
            }
            Some(Action::Quit) => break Ok(()),
            Some(Action::Copy) => {
                if let Some(text) = session.last(now) {
                    note = Some(copy(text));
                    (used, shown) = (true, None);
                }
                Ok(())
            }
            Some(Action::Shortcut) => portal.configure(&mut bus),
            Some(Action::Model) => {
                download.start(index(&config.model));
                Ok(())
            }
            None => Ok(()),
        };
        if let Err(error) = asked {
            break Err(error);
        }
        let asked = match window.as_mut().map(Window::ask) {
            Some(Ok(Some(ToApp::Saved))) => {
                saved = true;
                Ok(())
            }
            Some(Ok(Some(ToApp::Shortcut))) => portal.configure(&mut bus),
            Some(Ok(Some(ToApp::Download(at)))) => {
                download.start(at);
                Ok(())
            }
            Some(Err(_)) => {
                window = None;
                Ok(())
            }
            Some(Ok(None)) | None => Ok(()),
        };
        if let Err(error) = asked {
            break Err(error);
        }
        // The first worker stopped when it found no model.
        let mut reload = download.finished() == Some(index(&config.model));
        if saved && !matches!(session.status(), Status::Listening | Status::Processing) {
            saved = false;
            let new = config::load_config();
            reload |= new.model != config.model;
            if new.mode != config.mode {
                press = Press::new(&new.mode);
            }
            if new.indicator != config.indicator {
                overlay.show(Look::Hidden);
                overlay = Overlay::new(new.indicator);
            }
            backend.microphone.replace(new.microphone.clone());
            config = new;
        }
        if reload {
            session = Dictation::new(backend.clone());
        }
        session.tick(now);
    };
    if !session.shutdown(Duration::from_secs(5)) {
        // A hung native call cannot be stopped safely. Skip destructors
        // rather than unload the runtime underneath it.
        unsafe extern "C" {
            fn _exit(status: i32) -> !;
        }
        unsafe { _exit(1) }
    }
    result
}

/// Wait for one message and route it.
fn step(
    bus: &mut Bus,
    portal: &mut Portal,
    tray: &mut Tray,
    deadline: Instant,
) -> io::Result<(Option<Event>, Option<Action>)> {
    let Some(message) = bus.next(deadline)? else {
        return Ok((None, None));
    };
    if message.is("org.freedesktop.DBus", "NameOwnerChanged")
        && message.sender == "org.freedesktop.DBus"
    {
        let owner = message.body.get(2).and_then(Value::str).unwrap_or_default();
        let present = !owner.is_empty();
        match message.body.first().and_then(Value::str) {
            Some(tray::WATCHER) if present => drop(tray.register(bus)?),
            // Our own request may have started the service already in use.
            Some(portal::SERVICE) if !portal.is_owner(owner) => {
                if present {
                    portal.start(bus)?;
                } else {
                    *portal = Portal::new(APP);
                    portal.problem = Some("The desktop portal stopped");
                }
                return Ok((Some(Event::Lost), None));
            }
            _ => (),
        }
        return Ok((None, None));
    }
    // Locking the screen can swallow the release and changes what has focus.
    if message.member == "ActiveChanged" && message.body.first() == Some(&Value::Bool(true)) {
        return Ok((Some(Event::Lost), None));
    }
    if message.kind == dbus::Kind::Call && message.is(APPLICATION, "Activate") {
        let token = message.body.first().and_then(|d| d.get("activation-token"));
        tray.token = token.and_then(Value::str).unwrap_or_default().into();
        bus.answer(&message, Some(vec![]))?;
        return Ok((None, Some(Action::Settings)));
    }
    let event = portal.handle(bus, &message)?;
    Ok((event, tray.handle(bus, &message)?))
}
