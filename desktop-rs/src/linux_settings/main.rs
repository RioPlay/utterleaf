//! The Linux settings window. The tray app starts it and answers over stdin;
//! every preference is a local file that only Save writes.
use gtk::Ui;
use microphones::Microphone;
use std::{
    io::{self, Write},
    path::Path,
    sync::mpsc::{Receiver, TryRecvError, channel},
    time::{Duration, Instant},
};
use utterleaf_core::{
    config::{self, Config},
    linux::{
        APP,
        audio::{self, Input},
        launcher,
        link::{MODELS, Pack, ToApp, ToWindow},
        window::TOKEN,
    },
};

mod gtk;
mod layout;
mod microphones;

const MODES: [&str; 3] = ["hybrid", "hold", "toggle"];
const FORMATS: [&str; 2] = ["prose", "markdown"];
const TEST: Duration = Duration::from_secs(10);

/// Everything the window can change.
#[derive(Clone, Debug, PartialEq)]
struct Draft {
    config: Config,
    startup: bool,
    vocabulary: String,
    snippets: String,
}

/// A file the editor cannot represent must not be replaced by what it shows.
fn read_text(path: &Path) -> Result<String, String> {
    let why = |reason: &str| format!("{} {reason}, so it cannot be edited here", path.display());
    match std::fs::read_to_string(path) {
        Ok(text) if text.len() > config::MAX_TEXT_FILE_BYTES => Err(why("is over 256 KiB")),
        Ok(text) if text.contains('\0') => Err(why("is not plain text")),
        Ok(text) => Ok(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(_) => Err(why("could not be read")),
    }
}

/// Defaults for preferences. Words, models and hidden settings stay.
fn defaults(from: &Draft) -> Draft {
    let old = &from.config;
    Draft {
        config: Config {
            hotkey: old.hotkey.clone(),
            allow_network: old.allow_network,
            restore_clipboard: old.restore_clipboard,
            ort_path: old.ort_path.clone(),
            ..Config::default()
        },
        startup: false,
        ..from.clone()
    }
}

fn save(draft: &Draft, saved: &Draft) -> Result<(), String> {
    // Check everything first, so a mistake never leaves half of it saved.
    config::validate_vocabulary(&draft.vocabulary)?;
    config::validate_snippets(&draft.snippets)?;
    let failed = |what: &str, error: io::Error| format!("Could not save {what}: {error}");
    if draft.config != saved.config {
        config::save_config(&draft.config).map_err(|e| failed("settings", e))?;
    }
    if draft.vocabulary != saved.vocabulary {
        config::save_vocabulary_text(&draft.vocabulary).map_err(|e| failed("vocabulary", e))?;
    }
    if draft.snippets != saved.snippets {
        config::save_snippets_text(&draft.snippets).map_err(|e| failed("snippets", e))?;
    }
    if draft.startup != saved.startup {
        launcher::set_startup(draft.startup).map_err(|e| failed("start at sign-in", e))?;
    }
    Ok(())
}

struct Test {
    input: Input,
    until: Instant,
    loudest: f32,
}

struct App {
    ui: Ui,
    /// What is on disk.
    saved: Draft,
    /// Source names in menu order. The first is the system default.
    microphones: Vec<String>,
    test: Option<Test>,
    /// The last result to show until something else changes.
    message: Option<(Draft, String, bool)>,
    /// A close was requested with unsaved changes.
    closing: bool,
    packs: [Pack; 2],
    connected: bool,
}

impl App {
    fn new(microphones: Vec<Microphone>) -> Option<Self> {
        let ui = Ui::new(APP, &layout::window())?;
        for name in [
            "shortcut",
            "test",
            "v2-download",
            "v3-download",
            "reset",
            "discard",
            "save",
        ] {
            ui.on(name, "clicked");
        }
        ui.on("window", "close-request");
        let config = config::load_config();
        let mut names = vec![String::new()];
        for Microphone { name, description } in microphones {
            ui.append("microphone-list", &description);
            names.push(name);
        }
        if !names.contains(&config.microphone) {
            ui.append("microphone-list", "Chosen microphone (not connected)");
            names.push(config.microphone.clone());
        }
        let load = |name: &'static str, error, path: &Path| {
            read_text(path).unwrap_or_else(|why| {
                ui.set_number(name, "sensitive", 0);
                ui.set_text(error, "label", &why);
                String::new()
            })
        };
        let saved = Draft {
            startup: launcher::startup_enabled(),
            vocabulary: load("vocabulary", "vocabulary-error", &config::dictionary_path()),
            snippets: load("snippets", "snippets-error", &config::snippets_path()),
            config,
        };
        let app = Self {
            ui,
            saved,
            microphones: names,
            test: None,
            message: None,
            closing: false,
            packs: [Pack::Missing; 2],
            connected: true,
        };
        app.fill(&app.saved);
        app.ui
            .set_text("vocabulary-text", "text", &app.saved.vocabulary);
        app.ui
            .set_text("snippets-text", "text", &app.saved.snippets);
        Some(app)
    }

    /// Show a draft's preferences. Its words are never replaced while open.
    fn fill(&self, draft: &Draft) {
        let (ui, config) = (&self.ui, &draft.config);
        let at = |known: &[&str], value: &str| {
            known.iter().position(|k| *k == value).unwrap_or(0) as u32
        };
        let names: Vec<_> = self.microphones.iter().map(String::as_str).collect();
        ui.set_number("mode", "selected", at(&MODES, &config.mode));
        ui.set_number("microphone", "selected", at(&names, &config.microphone));
        ui.set_number("format", "selected", at(&FORMATS, &config.output_format));
        for (name, on) in [
            ("indicator", config.indicator),
            ("startup", draft.startup),
            ("cleanup", config.text_cleanup),
            ("fillers", config.remove_fillers),
            ("corrections", config.fix_corrections),
            ("v2", config.model != MODELS[1]),
            ("v3", config.model == MODELS[1]),
        ] {
            ui.set_number(name, "active", on.into());
        }
    }

    fn draft(&self) -> Draft {
        let ui = &self.ui;
        let on = |name| ui.number(name, "active") != 0;
        let pick = |name, known: &[&str]| {
            let at = ui.number(name, "selected") as usize;
            known.get(at).copied().unwrap_or_default().to_string()
        };
        let names: Vec<_> = self.microphones.iter().map(String::as_str).collect();
        Draft {
            config: Config {
                mode: pick("mode", &MODES),
                microphone: pick("microphone", &names),
                output_format: pick("format", &FORMATS),
                indicator: on("indicator"),
                text_cleanup: on("cleanup"),
                remove_fillers: on("fillers"),
                fix_corrections: on("corrections"),
                model: MODELS[usize::from(on("v3"))].into(),
                ..self.saved.config.clone()
            },
            startup: on("startup"),
            vocabulary: ui.text("vocabulary-text", "text"),
            snippets: ui.text("snippets-text", "text"),
        }
    }

    fn hear(&mut self, line: ToWindow) {
        match line {
            ToWindow::Present(token) => self.ui.present(&token),
            ToWindow::State {
                keys,
                problem,
                packs,
            } => {
                let title = if keys.is_empty() { "Not set" } else { &keys };
                self.ui.show_label("shortcut-title", title);
                let hint = if problem.is_empty() {
                    "Your desktop owns this shortcut and opens its own editor"
                } else {
                    &problem
                };
                self.ui.show_label("shortcut-hint", hint);
                self.packs = packs;
            }
        }
    }

    /// Returns a request for the tray app, or None to close the window.
    fn react(&mut self, event: &str) -> Option<Option<ToApp>> {
        let draft = self.draft();
        match event {
            "shortcut" => return Some(Some(ToApp::Shortcut)),
            "v2-download" => return Some(Some(ToApp::Download(0))),
            "v3-download" => return Some(Some(ToApp::Download(1))),
            "reset" => {
                self.fill(&defaults(&draft));
                let text = "Defaults are ready to save. Your words and models stay as they are";
                self.message = Some((self.draft(), text.into(), false));
            }
            "test" if self.test.is_some() => self.test = None,
            "test" => match Input::start(&draft.config.microphone) {
                Ok(input) => {
                    self.test = Some(Test {
                        input,
                        until: Instant::now() + TEST,
                        loudest: 0.,
                    });
                    self.ui
                        .show_label("test-hint", "Say something. Nothing is kept");
                }
                Err(why) => self.ui.show_label("test-hint", why),
            },
            "save" => match save(&draft, &self.saved) {
                Ok(()) => {
                    self.saved = draft.clone();
                    self.message = Some((draft, "Saved".into(), false));
                    if self.closing {
                        // The tray app reads this line after the window is gone.
                        tell(ToApp::Saved);
                        return None;
                    }
                    return Some(Some(ToApp::Saved));
                }
                Err(why) => self.message = Some((draft, why, true)),
            },
            "discard" => return None,
            "window" if draft == self.saved => return None,
            "window" => {
                self.closing = true;
                let text = "Save your changes before closing?";
                self.message = Some((draft, text.into(), false));
            }
            _ => (),
        }
        Some(None)
    }

    fn update(&mut self) {
        self.meter();
        let draft = self.draft();
        let dirty = draft != self.saved;
        if self.message.as_ref().is_some_and(|(at, ..)| *at != draft) {
            (self.message, self.closing) = (None, false);
        }
        let (text, error) = match &self.message {
            Some((_, text, error)) => (text.clone(), *error),
            None if dirty => ("Unsaved changes".into(), false),
            None if !self.connected => ("Utterleaf has quit".into(), false),
            None => (String::new(), false),
        };
        let ui = &mut self.ui;
        ui.show_label("status", &text);
        ui.show_class("status", "error", error);
        ui.show_flag("save", "sensitive", dirty);
        ui.show_flag("discard", "visible", self.closing && dirty);
        ui.show_flag("shortcut", "sensitive", self.connected);
        let busy = self.packs.iter().any(|p| matches!(p, Pack::Downloading(_)));
        for (at, hint, download, progress) in [
            (0, "v2-hint", "v2-download", "v2-progress"),
            (1, "v3-hint", "v3-download", "v3-progress"),
        ] {
            let pack = self.packs[at];
            let text = match pack {
                Pack::Present => "Installed".into(),
                Pack::Missing => "Not installed. The download is about 670 MB".into(),
                Pack::Failed => "Download or verification failed. Try again".into(),
                Pack::Downloading(percent) => format!("Downloading, {percent}%"),
            };
            ui.show_label(hint, &text);
            ui.show_flag(download, "visible", pack != Pack::Present);
            ui.show_flag(download, "sensitive", self.connected && !busy);
            let running = matches!(pack, Pack::Downloading(_));
            ui.show_flag(progress, "visible", running);
            if let Pack::Downloading(percent) = pack {
                ui.show_fraction(progress, "fraction", f64::from(percent) / 100.);
            }
        }
    }

    fn meter(&mut self) {
        const QUIET: f32 = 0.08;
        let mut level = 0.;
        if let Some(test) = &mut self.test {
            use utterleaf_core::dictation::Capture;
            level = audio::level();
            test.loudest = test.loudest.max(level);
            let (heard, lost) = (test.loudest >= QUIET, test.input.interrupted());
            if lost || Instant::now() >= test.until {
                // Dropping the input closes the microphone and frees its audio.
                (self.test, level) = (None, 0.);
                let hint = match (lost, heard) {
                    (true, _) => "The microphone stopped responding",
                    (_, true) => "The microphone works",
                    (_, false) => "No sound. Check that it is not muted, or pick another input",
                };
                self.ui.show_label("test-hint", hint);
            } else {
                gtk::wake_after(50);
            }
        }
        self.ui.show_fraction("level", "value", level.into());
        let testing = self.test.is_some();
        let label = if testing {
            "Stop _test"
        } else {
            "_Test microphone"
        };
        self.ui.show_label("test", label);
    }
}

fn tell(ask: ToApp) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(ask.line().as_bytes());
    let _ = out.flush();
}

fn listen() -> Receiver<ToWindow> {
    let (heard, lines) = channel();
    std::thread::spawn(move || {
        for line in io::stdin().lines().map_while(Result::ok) {
            if let Some(line) = ToWindow::parse(&line)
                && heard.send(line).is_err()
            {
                return;
            }
            gtk::wake();
        }
        drop(heard);
        gtk::wake();
    });
    lines
}

fn main() {
    let token = std::env::var(TOKEN).unwrap_or_default();
    let Some(mut app) = App::new(microphones::list()) else {
        eprintln!("Settings need a graphical desktop");
        std::process::exit(1);
    };
    let lines = listen();
    app.update();
    app.ui.present(&token);
    loop {
        app.ui.wait();
        loop {
            match lines.try_recv() {
                Ok(line) => app.hear(line),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) if app.connected => {
                    app.connected = false;
                    // The tray app quit. Stay only to keep unsaved changes.
                    if app.draft() == app.saved {
                        return;
                    }
                }
                Err(TryRecvError::Disconnected) => break,
            }
        }
        while let Some(event) = app.ui.event() {
            match app.react(event) {
                Some(Some(ask)) => tell(ask),
                Some(None) => (),
                None => return,
            }
        }
        app.update();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn click(app: &mut App, name: &str) -> Option<Option<ToApp>> {
        app.ui.click(name);
        let event = app.ui.event().unwrap();
        assert_eq!(event, name);
        let result = app.react(event);
        app.update();
        result
    }

    /// One test, because GTK belongs to a single thread. Nothing is shown.
    #[test]
    fn preferences_persist_reset_and_never_half_save() {
        let root = std::env::temp_dir().join(format!("utterleaf-window-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        // No other thread of this test program reads the environment.
        unsafe {
            std::env::set_var("UTTERLEAF_DATA_DIR", &root);
            std::env::set_var("XDG_CONFIG_HOME", &root);
        }
        let words = "# mine\nutter leaf = Utterleaf\n";
        fs::write(config::dictionary_path(), words).unwrap();
        fs::write(config::snippets_path(), b"bad \xff bytes").unwrap();
        let unplugged = "mode = \"toggle\"\nmicrophone = \"usb_mic\"\nhotkey = \"f8\"\n";
        fs::write(config::config_path(), unplugged).unwrap();
        let other = Microphone {
            name: "built_in".into(),
            description: "Built-in".into(),
        };
        let Some(mut app) = App::new(vec![other]) else {
            return eprintln!("skipped: no display");
        };
        let status = |app: &App| app.ui.text("status", "label");

        // Opening changes nothing, even with an unplugged microphone.
        app.update();
        assert_eq!(app.draft(), app.saved);
        assert_eq!(app.saved.config.microphone, "usb_mic");
        assert_eq!(app.ui.number("save", "sensitive"), 0);
        // An unreadable file is reported and cannot be overwritten.
        assert_eq!(app.ui.number("snippets", "sensitive"), 0);
        assert!(
            app.ui
                .text("snippets-error", "label")
                .contains("could not be read")
        );

        // A mistake in the words saves nothing at all.
        app.ui.set_number("microphone", "selected", 1);
        app.ui.set_number("v3", "active", 1);
        app.ui.set_text("vocabulary-text", "text", "no equals sign");
        app.update();
        assert_eq!(status(&app), "Unsaved changes");
        assert_eq!(click(&mut app, "save"), Some(None));
        assert!(status(&app).contains("line 1"), "{}", status(&app));
        assert_eq!(
            fs::read_to_string(config::config_path()).unwrap(),
            unplugged
        );

        // Closing asks first, and editing again withdraws the question.
        assert_eq!(app.react("window"), Some(None));
        app.update();
        assert_eq!(app.ui.number("discard", "visible"), 1);
        app.ui.set_text("vocabulary-text", "text", "rust = Rust");
        app.update();
        assert_eq!(app.ui.number("discard", "visible"), 0);

        assert_eq!(click(&mut app, "save"), Some(Some(ToApp::Saved)));
        let saved = config::load_config();
        assert_eq!(
            (saved.microphone.as_str(), saved.model.as_str()),
            ("built_in", "parakeet-v3")
        );
        assert_eq!(
            (saved.mode.as_str(), saved.hotkey.as_str()),
            ("toggle", "f8")
        );
        assert_eq!(config::load_vocabulary_text(), "rust = Rust");
        assert_eq!(
            fs::read(config::snippets_path()).unwrap(),
            b"bad \xff bytes"
        );
        assert_eq!(app.ui.number("save", "sensitive"), 0);

        // Reset waits for Save, and leaves words and hidden settings alone.
        click(&mut app, "reset");
        assert_eq!(config::load_config(), saved);
        assert!(status(&app).starts_with("Defaults are ready"));
        assert_eq!(click(&mut app, "save"), Some(Some(ToApp::Saved)));
        let reset = Config {
            hotkey: "f8".into(),
            ..Config::default()
        };
        assert_eq!(config::load_config(), reset);
        assert_eq!(config::load_vocabulary_text(), "rust = Rust");

        // Downloads follow what the tray app reports.
        app.hear(ToWindow::State {
            keys: "Meta+Control".into(),
            problem: String::new(),
            packs: [Pack::Present, Pack::Downloading(40)],
        });
        app.update();
        assert_eq!(app.ui.text("shortcut-title", "label"), "Meta+Control");
        assert_eq!(app.ui.number("v2-download", "visible"), 0);
        assert_eq!(app.ui.number("v3-download", "sensitive"), 0);
        assert_eq!(click(&mut app, "shortcut"), Some(Some(ToApp::Shortcut)));
        // With nothing unsaved, closing just closes.
        assert_eq!(app.react("window"), None);
        fs::remove_dir_all(&root).unwrap();
    }

    /// For a look at every page. Run it in a nested session.
    #[test]
    #[ignore = "opens the window for a few seconds"]
    fn shows_on_a_real_desktop() {
        let mut app = App::new(microphones::list()).expect("display");
        app.hear(ToWindow::State {
            keys: "Meta+Control".into(),
            problem: String::new(),
            packs: [Pack::Present, Pack::Downloading(37)],
        });
        eprintln!("{:?}", microphones::list());
        app.ui.present("");
        for page in ["dictation", "words", "speech"] {
            app.ui.set_text("pages", "visible-child-name", page);
            let until = Instant::now() + Duration::from_secs(3);
            while Instant::now() < until {
                app.update();
                gtk::wake_after(50);
                app.ui.wait();
            }
        }
    }
}
