//! Clean, fluid, zero-dependency native dark-glass Settings GUI (Win32 + 60 FPS double-buffered canvas).
//!
//! Features:
//! - Full Per-Monitor DPI scaling (100% / 125% / 150% / 200%+) + `WM_DPICHANGED` live resize
//! - Windows 11 native dark titlebar & rounded corners (`DwmSetWindowAttribute`)
//! - SDF anti-aliased dark-glass cards, animated pill toggle switches, segmented controls,
//!   3D-beveled keycaps, live microphone meter + Refresh, silence auto-stop pause selector
//! - Built-in explicit WinHTTP model downloader with live progress bar + Cancel
//! - Live ONNX Runtime engine latency telemetry badge (last decode ms & x RT)
//! - Native dark-styled multiline EDIT controls for Vocabulary & Voice Snippets + `Alt+1..4` nav

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::app::RuntimeStats;
use crate::audio::{self, Recorder};
use crate::config::{self, Config};
use crate::download;
use crate::hotkey::parse_hotkey;
use crate::ort;
use crate::polish::{PolishOptions, polish_local};
use crate::tray;
use crate::win32::{self, HBRUSH, HFONT, HWND, PAINTSTRUCT, RECT, Surface};

const BASE_SIDEBAR_W: i32 = 206;
const BASE_FOOTER_H: i32 = 62;
const TIMER_UI_ANIM: usize = 42;
const ID_EDIT_VOCAB: usize = 201;
const ID_EDIT_SNIPPETS: usize = 202;
const ID_EDIT_SAMPLE: usize = 203;

// Palette (Utterleaf dark-glass WCAG AA tokens)
const C_SIDEBAR: (u8, u8, u8) = (11, 16, 18);        // #0B1012
const C_BASE: (u8, u8, u8) = (14, 20, 23);           // #0E1417
const C_CARD: (u8, u8, u8) = (20, 28, 32);           // #141C20
const C_CARD_ALT: (u8, u8, u8) = (24, 34, 39);       // #182227
const C_INPUT_BG: (u8, u8, u8) = (13, 19, 22);       // #0D1316
const C_BORDER: (u8, u8, u8) = (34, 48, 54);         // #223036
const C_BORDER_HI: (u8, u8, u8) = (53, 76, 86);      // #354C56
const C_EMERALD: (u8, u8, u8) = (57, 217, 138);      // #39D98A
const C_EMERALD_BG: (u8, u8, u8) = (22, 49, 37);     // #163125
const C_EMERALD_BD: (u8, u8, u8) = (44, 132, 87);    // #2C8457
const C_AMBER: (u8, u8, u8) = (245, 158, 11);        // #F59E0B
const C_CORAL: (u8, u8, u8) = (248, 113, 113);       // #F87171
const C_TEXT: (u8, u8, u8) = (234, 242, 238);        // #EAF2EE
const C_MUTED: (u8, u8, u8) = (156, 179, 170);       // #9CB3AA
const C_DARK_INK: (u8, u8, u8) = (9, 22, 16);        // #091610

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Dictation,
    Vocabulary,
    Commands,
    SpeechPrivacy,
}

#[derive(Clone, Debug)]
enum ControlId {
    Nav(Page),
    RecordHotkey,
    PresetHotkey(&'static str),
    Mode(&'static str),
    CycleMic,
    RefreshMics,
    TestMic,
    PauseMs(u32),
    OutputFormat(&'static str),
    Toggle(&'static str),
    SelectModel(&'static str),
    DownloadModel(&'static str),
    CancelDownload,
    RefreshModels,
    RunPreview,
    ResetDefaults,
    Close,
    Save,
}

#[derive(Clone, Debug)]
struct HitZone {
    rect: RECT,
    id: ControlId,
}

#[derive(Clone, Debug, Default)]
struct DownloadUiState {
    active: bool,
    model: String,
    label: String,
    fraction: f32,
    error: Option<String>,
    completed: bool,
}

struct FontSet {
    eyebrow: HFONT,
    title: HFONT,
    section: HFONT,
    body: HFONT,
    bold: HFONT,
    hint: HFONT,
    mono: HFONT,
}

impl FontSet {
    fn new(dpi: u32) -> Self {
        let sc = |px: i32| ((px as f32 * dpi as f32) / 96.0).round() as i32;
        Self {
            eyebrow: win32::create_ui_font(sc(11), true),
            title: win32::create_ui_font(sc(24), true),
            section: win32::create_ui_font(sc(14), true),
            body: win32::create_ui_font(sc(13), false),
            bold: win32::create_ui_font(sc(13), true),
            hint: win32::create_ui_font(sc(12), false),
            mono: win32::create_ui_font(sc(12), true),
        }
    }

    fn destroy(&mut self) {
        unsafe {
            for f in [self.eyebrow, self.title, self.section, self.body, self.bold, self.hint, self.mono] {
                if !f.is_null() {
                    win32::DeleteObject(f);
                }
            }
        }
    }
}

struct SettingsState {
    dpi: u32,
    draft: Config,
    baseline: Config,
    vocab_text: String,
    vocab_baseline: String,
    snippets_text: String,
    snippets_baseline: String,
    sample_text: String,
    preview_output: String,
    start_at_login: bool,
    start_at_login_baseline: bool,
    page: Page,
    scroll_y: i32,
    max_scroll: i32,
    hover_idx: Option<usize>,
    pressed_idx: Option<usize>,
    hits: Vec<HitZone>,
    toggle_anim: std::collections::HashMap<&'static str, f32>,
    recording_hotkey: bool,
    captured_mods: Vec<&'static str>,
    mics: Vec<String>,
    mic_testing: bool,
    mic_level: f32,
    mic_status: String,
    mic_stop: Arc<AtomicBool>,
    mic_live_rms: Arc<Mutex<f32>>,
    v2_installed: bool,
    v2_size: String,
    v3_installed: bool,
    v3_size: String,
    ort_found: bool,
    dl_state: Arc<Mutex<DownloadUiState>>,
    dl_cancel: Arc<AtomicBool>,
    runtime_stats: Option<Arc<Mutex<RuntimeStats>>>,
    status: String,
    status_error: bool,
    edit_vocab: HWND,
    edit_snippets: HWND,
    edit_sample: HWND,
    edit_brush: HBRUSH,
    fonts: FontSet,
    backbuf: Option<Surface>,
    last_anim: Instant,
    on_saved: Option<Box<dyn Fn(&Config, &str, &str) + Send>>,
}

impl SettingsState {
    fn new(
        cfg: Config,
        dpi: u32,
        runtime_stats: Option<Arc<Mutex<RuntimeStats>>>,
        on_saved: Option<Box<dyn Fn(&Config, &str, &str) + Send>>,
    ) -> Self {
        let vocab = config::load_vocabulary_text();
        let snippets = config::load_snippets_text();
        let login = config::startup_enabled();
        let mut mics = vec!["System default".to_string()];
        for dev in audio::list_input_devices() {
            if !mics.contains(&dev) {
                mics.push(dev);
            }
        }
        let v2_installed = ort::inspect_model("parakeet-v2").installed;
        let v3_installed = ort::inspect_model("parakeet-v3").installed;
        let v2_size = if v2_installed {
            download::format_bytes(download::model_size_bytes("parakeet-v2"))
        } else {
            "~660 MB".to_string()
        };
        let v3_size = if v3_installed {
            download::format_bytes(download::model_size_bytes("parakeet-v3"))
        } else {
            "~670 MB".to_string()
        };
        let ort_found = ort::find_onnxruntime_dll(&cfg.ort_path).is_some();

        let mut toggle_anim = std::collections::HashMap::new();
        for (k, v) in [
            ("indicator", cfg.indicator),
            ("live_preview", cfg.live_preview),
            ("live_typing", cfg.live_typing),
            ("beep", cfg.beep),
            ("speech_end_enabled", cfg.speech_end_enabled),
            ("start_at_login", login),
            ("text_cleanup", cfg.text_cleanup),
            ("remove_fillers", cfg.remove_fillers),
            ("fix_corrections", cfg.fix_corrections),
            ("restore_clipboard", cfg.restore_clipboard),
            ("allow_network", cfg.allow_network),
        ] {
            toggle_anim.insert(k, if v { 1.0 } else { 0.0 });
        }

        Self {
            dpi: dpi.max(96),
            baseline: cfg.clone(),
            draft: cfg,
            vocab_baseline: vocab.clone(),
            vocab_text: vocab,
            snippets_baseline: snippets.clone(),
            snippets_text: snippets,
            sample_text: "um how does utter leaf work".to_string(),
            preview_output: "How does Utterleaf work?".to_string(),
            start_at_login: login,
            start_at_login_baseline: login,
            page: Page::Dictation,
            scroll_y: 0,
            max_scroll: 0,
            hover_idx: None,
            pressed_idx: None,
            hits: Vec::new(),
            toggle_anim,
            recording_hotkey: false,
            captured_mods: Vec::new(),
            mics,
            mic_testing: false,
            mic_level: 0.0,
            mic_status: "5-second check · audio stays local and is discarded.".to_string(),
            mic_stop: Arc::new(AtomicBool::new(false)),
            mic_live_rms: Arc::new(Mutex::new(0.0)),
            v2_installed,
            v2_size,
            v3_installed,
            v3_size,
            ort_found,
            dl_state: Arc::new(Mutex::new(DownloadUiState::default())),
            dl_cancel: Arc::new(AtomicBool::new(false)),
            runtime_stats,
            status: "All changes saved · Local dictation".to_string(),
            status_error: false,
            edit_vocab: std::ptr::null_mut(),
            edit_snippets: std::ptr::null_mut(),
            edit_sample: std::ptr::null_mut(),
            edit_brush: unsafe { win32::CreateSolidBrush(win32::rgb(C_INPUT_BG.0, C_INPUT_BG.1, C_INPUT_BG.2)) },
            fonts: FontSet::new(dpi.max(96)),
            backbuf: None,
            last_anim: Instant::now(),
            on_saved,
        }
    }

    #[inline]
    fn s(&self, px: i32) -> i32 {
        scale_px(px, self.dpi)
    }

    fn set_dpi(&mut self, new_dpi: u32) {
        let clamped = new_dpi.clamp(96, 288);
        if clamped != self.dpi {
            self.dpi = clamped;
            self.fonts.destroy();
            self.fonts = FontSet::new(clamped);
            unsafe {
                for e in [self.edit_vocab, self.edit_snippets, self.edit_sample] {
                    if !e.is_null() {
                        win32::SendMessageW(e, win32::WM_SETFONT, self.fonts.body as usize, 1);
                    }
                }
            }
        }
    }

    fn is_dirty(&self) -> bool {
        self.draft != self.baseline
            || self.vocab_text != self.vocab_baseline
            || self.snippets_text != self.snippets_baseline
            || self.start_at_login != self.start_at_login_baseline
    }

    fn get_toggle(&self, key: &str) -> bool {
        match key {
            "indicator" => self.draft.indicator,
            "live_preview" => self.draft.live_preview,
            "live_typing" => self.draft.live_typing,
            "beep" => self.draft.beep,
            "speech_end_enabled" => self.draft.speech_end_enabled,
            "start_at_login" => self.start_at_login,
            "text_cleanup" => self.draft.text_cleanup,
            "remove_fillers" => self.draft.remove_fillers,
            "fix_corrections" => self.draft.fix_corrections,
            "restore_clipboard" => self.draft.restore_clipboard,
            "allow_network" => self.draft.allow_network,
            _ => false,
        }
    }

    fn flip_toggle(&mut self, key: &str) {
        match key {
            "indicator" => self.draft.indicator = !self.draft.indicator,
            "live_preview" => self.draft.live_preview = !self.draft.live_preview,
            "live_typing" => self.draft.live_typing = !self.draft.live_typing,
            "beep" => self.draft.beep = !self.draft.beep,
            "speech_end_enabled" => self.draft.speech_end_enabled = !self.draft.speech_end_enabled,
            "start_at_login" => self.start_at_login = !self.start_at_login,
            "text_cleanup" => self.draft.text_cleanup = !self.draft.text_cleanup,
            "remove_fillers" => self.draft.remove_fillers = !self.draft.remove_fillers,
            "fix_corrections" => self.draft.fix_corrections = !self.draft.fix_corrections,
            "restore_clipboard" => self.draft.restore_clipboard = !self.draft.restore_clipboard,
            "allow_network" => self.draft.allow_network = !self.draft.allow_network,
            _ => {}
        }
        self.refresh_status_line();
    }

    fn refresh_status_line(&mut self) {
        self.status_error = false;
        if self.recording_hotkey {
            self.status = "Press your desired shortcut now (Esc to cancel)…".to_string();
        } else if self.is_dirty() {
            self.status = "Unsaved changes · Press Ctrl+S or Save changes".to_string();
        } else {
            self.status = "All changes saved · Local dictation".to_string();
        }
    }

    fn refresh_models(&mut self) {
        self.v2_installed = ort::inspect_model("parakeet-v2").installed;
        self.v3_installed = ort::inspect_model("parakeet-v3").installed;
        self.v2_size = if self.v2_installed {
            download::format_bytes(download::model_size_bytes("parakeet-v2"))
        } else {
            "~660 MB".to_string()
        };
        self.v3_size = if self.v3_installed {
            download::format_bytes(download::model_size_bytes("parakeet-v3"))
        } else {
            "~670 MB".to_string()
        };
        self.ort_found = ort::find_onnxruntime_dll(&self.draft.ort_path).is_some();
    }

    fn start_download(&mut self, hwnd: HWND, model: &'static str) {
        if self.dl_state.lock().unwrap().active {
            return;
        }
        let msg = win32::to_wide(&format!(
            "Download {model} (pinned onnx-asr-v0.13) from Hugging Face now?\n\n\
             This fetches ~660 MB via Windows WinHTTP into your local Utterleaf models folder.\n\
             Your ongoing network preference stays unchanged."
        ));
        let title = win32::to_wide("Download speech model?");
        let ans = unsafe { win32::MessageBoxW(hwnd, msg.as_ptr(), title.as_ptr(), 0x0000_0024) };
        if ans != 6 {
            return;
        }
        self.dl_cancel.store(false, Ordering::Release);
        {
            let mut ds = self.dl_state.lock().unwrap();
            ds.active = true;
            ds.model = model.to_string();
            ds.label = format!("Connecting to Hugging Face for {model}…");
            ds.fraction = 0.0;
            ds.error = None;
            ds.completed = false;
        }
        unsafe {
            win32::SetTimer(hwnd, TIMER_UI_ANIM, 40, std::ptr::null());
        }
        let ds_arc = Arc::clone(&self.dl_state);
        let cancel_arc = Arc::clone(&self.dl_cancel);
        std::thread::spawn(move || {
            let res = download::download_model_pack(model, &cancel_arc, |p| {
                let mut ds = ds_arc.lock().unwrap();
                let frac = if p.bytes_total > 0 {
                    (p.bytes_done as f32 / p.bytes_total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                ds.fraction = frac;
                ds.label = format!(
                    "[{}/{}] {} · {} / {}",
                    p.file_index,
                    p.total_files,
                    p.file_name,
                    download::format_bytes(p.bytes_done),
                    download::format_bytes(p.bytes_total)
                );
            });
            let mut ds = ds_arc.lock().unwrap();
            ds.active = false;
            match res {
                Ok(()) => {
                    ds.fraction = 1.0;
                    ds.completed = true;
                    ds.label = format!("{model} installed locally.");
                }
                Err(e) => {
                    ds.error = Some(e);
                }
            }
        });
    }

    fn sync_edits_from_hwnds(&mut self) {
        if !self.edit_vocab.is_null() {
            self.vocab_text = read_edit_text(self.edit_vocab);
        }
        if !self.edit_snippets.is_null() {
            self.snippets_text = read_edit_text(self.edit_snippets);
        }
        if !self.edit_sample.is_null() {
            self.sample_text = read_edit_text(self.edit_sample);
        }
    }

    fn run_preview(&mut self) {
        self.sync_edits_from_hwnds();
        let vocab = config::parse_vocabulary(&self.vocab_text);
        let snippets = match config::validate_snippets(&self.snippets_text) {
            Ok(s) => s,
            Err(e) => {
                self.preview_output = format!("Snippet error: {e}");
                return;
            }
        };
        let opts = PolishOptions {
            app_name: "",
            vocab: &vocab,
            snippets: &snippets,
            text_cleanup: self.draft.text_cleanup,
            remove_fillers: self.draft.remove_fillers,
            fix_corrections: self.draft.fix_corrections,
            output_format: &self.draft.output_format,
        };
        let res = polish_local(&self.sample_text, &opts);
        self.preview_output = if res.text.is_empty() {
            "(discarded / empty)".to_string()
        } else {
            res.text
        };
    }

    fn save(&mut self) {
        self.sync_edits_from_hwnds();
        if let Err(e) = parse_hotkey(&self.draft.hotkey) {
            self.status = e;
            self.status_error = true;
            return;
        }
        if let Err(e) = config::validate_vocabulary(&self.vocab_text) {
            self.status = e;
            self.status_error = true;
            return;
        }
        if let Err(e) = config::validate_snippets(&self.snippets_text) {
            self.status = e;
            self.status_error = true;
            return;
        }
        if let Err(e) = config::save_config(&self.draft) {
            self.status = format!("Could not save config: {e}");
            self.status_error = true;
            return;
        }
        if self.vocab_text != self.vocab_baseline
            && let Err(e) = config::save_vocabulary_text(&self.vocab_text)
        {
            self.status = format!("Saved settings, but vocabulary failed: {e}");
            self.status_error = true;
            return;
        }
        if self.snippets_text != self.snippets_baseline
            && let Err(e) = config::save_snippets_text(&self.snippets_text)
        {
            self.status = format!("Saved settings, but snippets failed: {e}");
            self.status_error = true;
            return;
        }
        if self.start_at_login != self.start_at_login_baseline
            && let Err(e) = config::set_startup_enabled(self.start_at_login)
        {
            self.status = e;
            self.status_error = true;
            return;
        }
        self.baseline = self.draft.clone();
        self.vocab_baseline = self.vocab_text.clone();
        self.snippets_baseline = self.snippets_text.clone();
        self.start_at_login_baseline = self.start_at_login;
        self.status_error = false;
        self.status = "Saved · Applied immediately".to_string();
        if let Some(cb) = &self.on_saved {
            cb(&self.draft, &self.vocab_text, &self.snippets_text);
        }
    }

    fn reset_defaults(&mut self) {
        let keep_net = self.draft.allow_network;
        let keep_clip = self.draft.restore_clipboard;
        let keep_ort = self.draft.ort_path.clone();
        self.draft = Config::default();
        self.draft.allow_network = keep_net;
        self.draft.restore_clipboard = keep_clip;
        self.draft.ort_path = keep_ort;
        self.start_at_login = false;
        self.status_error = false;
        self.status = "Defaults staged (vocabulary, snippets & models preserved) · Click Save".to_string();
    }

    fn toggle_mic_test(&mut self) {
        if self.mic_testing {
            self.mic_stop.store(true, Ordering::Release);
            self.mic_testing = false;
            self.mic_level = 0.0;
            self.mic_status = "Microphone check stopped.".to_string();
            return;
        }
        self.mic_testing = true;
        self.mic_stop.store(false, Ordering::Release);
        self.mic_status = "Listening for 5 seconds… speak into your mic.".to_string();
        let device = self.draft.microphone.clone();
        let stop = Arc::clone(&self.mic_stop);
        let live = Arc::clone(&self.mic_live_rms);
        std::thread::spawn(move || {
            let mut rec = Recorder::new(device);
            if rec.start().is_err() {
                *live.lock().unwrap() = -1.0;
                stop.store(true, Ordering::Release);
                return;
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            while !stop.load(Ordering::Acquire) && Instant::now() < deadline {
                let (_, rms) = rec.levels();
                *live.lock().unwrap() = (rms * 8.0).clamp(0.0, 1.0);
                std::thread::sleep(Duration::from_millis(25));
            }
            rec.abort();
            *live.lock().unwrap() = 0.0;
            stop.store(true, Ordering::Release);
        });
    }

    fn step_animations(&mut self) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last_anim).as_secs_f32().clamp(0.004, 0.05);
        self.last_anim = now;
        let mut animating = false;

        let keys: Vec<&'static str> = self.toggle_anim.keys().copied().collect();
        for k in keys {
            let target = if self.get_toggle(k) { 1.0 } else { 0.0 };
            let cur = self.toggle_anim[k];
            if (cur - target).abs() > 0.005 {
                let next = cur + (target - cur) * (18.0 * dt).min(1.0);
                self.toggle_anim.insert(k, if (next - target).abs() < 0.005 { target } else { next });
                animating = true;
            }
        }

        if self.mic_testing {
            let val = *self.mic_live_rms.lock().unwrap();
            if val < 0.0 {
                self.mic_testing = false;
                self.mic_level = 0.0;
                self.mic_status = "Microphone unavailable. Check Windows privacy settings.".to_string();
            } else if self.mic_stop.load(Ordering::Acquire) {
                self.mic_testing = false;
                self.mic_level = 0.0;
                self.mic_status = "Microphone check complete.".to_string();
            } else {
                self.mic_level += (val - self.mic_level) * (20.0 * dt).min(1.0);
                animating = true;
            }
        }

        let (dl_active, dl_completed, dl_model) = {
            let mut ds = self.dl_state.lock().unwrap();
            let comp = ds.completed;
            if comp {
                ds.completed = false;
            }
            (ds.active, comp, ds.model.clone())
        };
        if dl_active {
            animating = true;
        }
        if dl_completed {
            self.refresh_models();
            self.status_error = false;
            self.status = format!("{dl_model} installed · ready to use.");
            if let Some(cb) = &self.on_saved {
                cb(&self.draft, &self.vocab_text, &self.snippets_text);
            }
        }

        animating
    }

    fn render(&mut self, w: i32, h: i32) {
        if self.backbuf.as_ref().map(|s| (s.width, s.height)) != Some((w, h)) {
            self.backbuf = Surface::new(w, h);
        }
        self.hits.clear();

        let dpi = self.dpi;
        let sc = |px: i32| scale_px(px, dpi);
        let sf = |px: f32| (px * dpi as f32) / 96.0;
        let sidebar_w = sc(BASE_SIDEBAR_W);
        let footer_h = sc(BASE_FOOTER_H);

        let mut edit_positions: [(HWND, Option<RECT>); 3] = [
            (self.edit_vocab, None),
            (self.edit_snippets, None),
            (self.edit_sample, None),
        ];

        let page = self.page;
        let scroll_y = self.scroll_y;
        let hover_idx = self.hover_idx;
        let pressed_idx = self.pressed_idx;
        let draft = self.draft.clone();
        let dirty = self.is_dirty();
        let status = self.status.clone();
        let status_error = self.status_error;
        let recording_hotkey = self.recording_hotkey;
        let mic_testing = self.mic_testing;
        let mic_level = self.mic_level;
        let mic_status = self.mic_status.clone();
        let preview_output = self.preview_output.clone();
        let vocab_empty = self.vocab_text.trim().is_empty();
        let snippets_empty = self.snippets_text.trim().is_empty();
        let v2_installed = self.v2_installed;
        let v2_size = self.v2_size.clone();
        let v3_installed = self.v3_installed;
        let v3_size = self.v3_size.clone();
        let ort_found = self.ort_found;
        let dl = self.dl_state.lock().unwrap().clone();
        let live_stats = self.runtime_stats.as_ref().map(|s| s.lock().unwrap().clone());
        let toggle_anim = self.toggle_anim.clone();
        let f_eyebrow = self.fonts.eyebrow;
        let f_title = self.fonts.title;
        let f_section = self.fonts.section;
        let f_body = self.fonts.body;
        let f_bold = self.fonts.bold;
        let f_hint = self.fonts.hint;
        let f_mono = self.fonts.mono;

        let Some(surf) = self.backbuf.as_mut() else {
            return;
        };

        // 1. Background fill
        surf.clear((255 << 24) | ((C_BASE.0 as u32) << 16) | ((C_BASE.1 as u32) << 8) | (C_BASE.2 as u32));

        // 2. Left Sidebar
        surf.fill_round_rect(0.0, 0.0, sidebar_w as f32, (h - footer_h) as f32, 0.0, (C_SIDEBAR.0, C_SIDEBAR.1, C_SIDEBAR.2, 255), None, 0.0);
        surf.fill_round_rect((sidebar_w - 1) as f32, 0.0, 1.0, (h - footer_h) as f32, 0.0, (C_BORDER.0, C_BORDER.1, C_BORDER.2, 255), None, 0.0);

        // Stylized leaf brand mark (DPI-scaled!)
        let b_x = sc(20);
        let b_y = sc(20);
        let b_sz = sc(28);
        surf.fill_round_rect(b_x as f32, b_y as f32, b_sz as f32, b_sz as f32, sf(8.0), (C_EMERALD_BG.0, C_EMERALD_BG.1, C_EMERALD_BG.2, 255), Some((C_EMERALD.0, C_EMERALD.1, C_EMERALD.2, 165)), 1.0);
        let lcx = b_x as f32 + b_sz as f32 * 0.5;
        let lcy = b_y as f32 + b_sz as f32 * 0.5;
        let lrad = b_sz as f32 * 0.31;
        for py in (b_y + sc(4))..(b_y + b_sz - sc(4)) {
            for px in (b_x + sc(4))..(b_x + b_sz - sc(4)) {
                let ux = (px as f32 - lcx) / lrad;
                let uy = (py as f32 - lcy) / lrad;
                let rx = (ux + uy) * std::f32::consts::FRAC_1_SQRT_2;
                let ry = (-ux + uy) * std::f32::consts::FRAC_1_SQRT_2;
                let edge = 0.62 * (1.0 - rx * rx) - ry.abs();
                if rx.abs() <= 1.0 && edge > -0.09 {
                    let cov = ((edge + 0.07) * 7.5).clamp(0.0, 1.0);
                    let vein = if rx > -0.6 && rx < 0.75 && ry.abs() < 0.08 { 0.48 } else { 1.0 };
                    surf.blend_px(
                        px,
                        py,
                        (C_EMERALD.0 as f32 * vein) as u8,
                        (C_EMERALD.1 as f32 * vein) as u8,
                        (C_EMERALD.2 as f32 * vein) as u8,
                        (cov * 255.0) as u8,
                    );
                }
            }
        }
        surf.draw_text("Utterleaf", RECT { left: sc(56), top: sc(18), right: sidebar_w - sc(8), bottom: sc(40) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
        surf.draw_text("NATIVE RUST", RECT { left: sc(56), top: sc(36), right: sidebar_w - sc(8), bottom: sc(52) }, f_eyebrow, C_EMERALD, win32::DT_LEFT | win32::DT_SINGLELINE, true);

        let nav_items = [
            (Page::Dictation, "Dictation", "Alt+1"),
            (Page::Vocabulary, "Vocabulary & Snippets", "Alt+2"),
            (Page::Commands, "Voice Commands", "Alt+3"),
            (Page::SpeechPrivacy, "Speech & Privacy", "Alt+4"),
        ];
        let mut hits: Vec<HitZone> = Vec::new();
        for (i, &(p, label, _shortcut)) in nav_items.iter().enumerate() {
            let y = sc(74) + i as i32 * sc(44);
            let r = RECT { left: sc(12), top: y, right: sidebar_w - sc(12), bottom: y + sc(36) };
            let idx = hits.len();
            hits.push(HitZone { rect: r, id: ControlId::Nav(p) });
            let selected = page == p;
            let hovered = hover_idx == Some(idx);
            if selected {
                surf.fill_round_rect(r.left as f32, r.top as f32, r.width() as f32, r.height() as f32, sf(9.0), (C_EMERALD_BG.0, C_EMERALD_BG.1, C_EMERALD_BG.2, 255), Some((C_EMERALD_BD.0, C_EMERALD_BD.1, C_EMERALD_BD.2, 255)), 1.0);
                surf.fill_round_rect((r.left + sc(3)) as f32, (r.top + sc(8)) as f32, sf(3.0), (r.height() - sc(16)) as f32, sf(1.5), (C_EMERALD.0, C_EMERALD.1, C_EMERALD.2, 255), None, 0.0);
            } else if hovered {
                surf.fill_round_rect(r.left as f32, r.top as f32, r.width() as f32, r.height() as f32, sf(9.0), (22, 31, 36, 255), None, 0.0);
            }
            let text_col = if selected || hovered { C_TEXT } else { C_MUTED };
            let font = if selected { f_bold } else { f_body };
            surf.draw_text(label, RECT { left: r.left + sc(15), top: r.top, right: r.right - sc(6), bottom: r.bottom }, font, text_col, win32::DT_LEFT | win32::DT_VCENTER | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS, true);
        }

        surf.draw_text(
            "Local only · Zero crates\nNo account · No telemetry",
            RECT { left: sc(20), top: h - footer_h - sc(46), right: sidebar_w - sc(10), bottom: h - footer_h - sc(10) },
            f_hint,
            C_MUTED,
            win32::DT_LEFT,
            true,
        );

        // 3. Scrollable Content Area
        let content_x = sidebar_w + sc(28);
        let content_w = (w - sidebar_w - sc(56)).clamp(sc(360), sc(760));
        let content_bottom = h - footer_h;
        let mut cy = sc(24) - scroll_y;

        let draw_header = |surf: &mut Surface, cy: &mut i32, eyebrow: &str, title: &str, sub: &str| {
            surf.draw_text(eyebrow, RECT { left: content_x, top: *cy, right: content_x + content_w, bottom: *cy + sc(16) }, f_eyebrow, C_EMERALD, win32::DT_LEFT | win32::DT_SINGLELINE, true);
            *cy += sc(18);
            surf.draw_text(title, RECT { left: content_x, top: *cy, right: content_x + content_w, bottom: *cy + sc(30) }, f_title, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
            *cy += sc(32);
            if !sub.is_empty() {
                surf.draw_text(sub, RECT { left: content_x, top: *cy, right: content_x + content_w, bottom: *cy + sc(20) }, f_hint, C_MUTED, win32::DT_LEFT | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS, true);
                *cy += sc(26);
            } else {
                *cy += sc(10);
            }
        };

        let draw_button = |surf: &mut Surface, hits: &mut Vec<HitZone>, rect: RECT, label: &str, id: ControlId, primary: bool, enabled: bool| {
            let idx = hits.len();
            if enabled {
                hits.push(HitZone { rect, id });
            }
            let hovered = enabled && hover_idx == Some(idx);
            let pressed = enabled && pressed_idx == Some(idx);
            let (bg, bd, fg) = if !enabled {
                ((20, 27, 30, 255), (31, 41, 46, 255), (96, 114, 108))
            } else if primary {
                let c = if pressed { (36, 178, 106, 255) } else if hovered { (76, 232, 156, 255) } else { (C_EMERALD.0, C_EMERALD.1, C_EMERALD.2, 255) };
                (c, (C_EMERALD.0, C_EMERALD.1, C_EMERALD.2, 255), C_DARK_INK)
            } else {
                let c = if pressed { (28, 39, 45, 255) } else if hovered { (34, 48, 55, 255) } else { (C_CARD_ALT.0, C_CARD_ALT.1, C_CARD_ALT.2, 255) };
                let b = if hovered { (C_BORDER_HI.0, C_BORDER_HI.1, C_BORDER_HI.2, 255) } else { (C_BORDER.0, C_BORDER.1, C_BORDER.2, 255) };
                (c, b, C_TEXT)
            };
            surf.fill_round_rect(rect.left as f32, rect.top as f32, rect.width() as f32, rect.height() as f32, sf(8.0), bg, Some(bd), 1.0);
            surf.draw_text(label, rect, if primary { f_bold } else { f_body }, fg, win32::DT_CENTER | win32::DT_VCENTER | win32::DT_SINGLELINE, true);
        };

        let draw_toggle_row = |surf: &mut Surface, hits: &mut Vec<HitZone>, x: i32, y: i32, rw: i32, title: &str, hint: &str, key: &'static str| {
            let sw_w = sc(42);
            let sw_h = sc(24);
            let sw_x = x + rw - sw_w;
            let sw_y = y + sc(4);
            let row_rect = RECT { left: x, top: y, right: x + rw, bottom: y + sc(44) };
            let idx = hits.len();
            hits.push(HitZone { rect: row_rect, id: ControlId::Toggle(key) });
            let t = toggle_anim.get(key).copied().unwrap_or(0.0);
            let hovered = hover_idx == Some(idx);

            surf.draw_text(title, RECT { left: x, top: y, right: sw_x - sc(14), bottom: y + sc(20) }, f_body, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
            surf.draw_text(hint, RECT { left: x, top: y + sc(20), right: sw_x - sc(14), bottom: y + sc(38) }, f_hint, C_MUTED, win32::DT_LEFT | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS, true);

            let tr = (24.0 + t * (C_EMERALD.0 as f32 - 24.0)) as u8;
            let tg = (34.0 + t * (C_EMERALD.1 as f32 - 34.0)) as u8;
            let tb = (39.0 + t * (C_EMERALD.2 as f32 - 39.0)) as u8;
            let bd = if hovered { C_BORDER_HI } else if t > 0.5 { C_EMERALD } else { C_BORDER };
            surf.fill_round_rect(sw_x as f32, sw_y as f32, sw_w as f32, sw_h as f32, sf(12.0), (tr, tg, tb, 255), Some((bd.0, bd.1, bd.2, 255)), 1.0);
            let thumb_cx = sw_x as f32 + sf(12.0) + t * sf(18.0);
            let thumb_cy = sw_y as f32 + sf(12.0);
            surf.fill_circle(thumb_cx, thumb_cy, sf(8.5), (245, 250, 248, 255));
        };

        let ix = content_x + sc(18);
        let iw = content_w - sc(36);

        match page {
            Page::Dictation => {
                draw_header(surf, &mut cy, "SETTINGS", "Dictation", "Zero-latency local push-to-talk, hands-free lock, and live streaming.");

                // Hero shortcut banner
                let hero_h = sc(84);
                surf.fill_round_rect(content_x as f32, cy as f32, content_w as f32, hero_h as f32, sf(12.0), (C_EMERALD_BG.0, C_EMERALD_BG.1, C_EMERALD_BG.2, 255), Some((C_EMERALD_BD.0, C_EMERALD_BD.1, C_EMERALD_BD.2, 255)), 1.0);
                let verb = match draft.mode.as_str() {
                    "hybrid" => "Hold or tap",
                    "toggle" => "Press",
                    _ => "Hold",
                };
                let mut kx = content_x + sc(18);
                surf.draw_text(verb, RECT { left: kx, top: cy + sc(16), right: kx + sc(104), bottom: cy + sc(40) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_VCENTER | win32::DT_SINGLELINE, true);
                kx += if draft.mode == "hybrid" { sc(90) } else { sc(48) };
                let parts: Vec<String> = draft.hotkey.split('+').map(|p| {
                    let mut c = p.trim().chars();
                    match c.next() {
                        Some(ch) => ch.to_uppercase().collect::<String>() + c.as_str(),
                        None => String::new(),
                    }
                }).collect();
                for (pi, part) in parts.iter().enumerate() {
                    let kw = sc((part.len() as i32 * 9 + 18).max(36));
                    surf.fill_round_rect(kx as f32, (cy + sc(15)) as f32, kw as f32, sc(26) as f32, sf(6.0), (14, 24, 20, 255), Some((C_EMERALD.0, C_EMERALD.1, C_EMERALD.2, 190)), 1.1);
                    surf.draw_text(part, RECT { left: kx, top: cy + sc(15), right: kx + kw, bottom: cy + sc(41) }, f_mono, C_EMERALD, win32::DT_CENTER | win32::DT_VCENTER | win32::DT_SINGLELINE, true);
                    kx += kw + sc(6);
                    if pi + 1 < parts.len() {
                        surf.draw_text("+", RECT { left: kx - sc(2), top: cy + sc(15), right: kx + sc(10), bottom: cy + sc(41) }, f_bold, C_MUTED, win32::DT_CENTER | win32::DT_VCENTER | win32::DT_SINGLELINE, true);
                        kx += sc(12);
                    }
                }
                surf.draw_text("to talk", RECT { left: kx + sc(4), top: cy + sc(16), right: content_x + content_w - sc(18), bottom: cy + sc(40) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_VCENTER | win32::DT_SINGLELINE, true);
                let step_copy = match draft.mode.as_str() {
                    "hybrid" => "Hold to talk and release to paste, or quick-tap (<300ms) to lock hands-free. Esc cancels.",
                    "toggle" => "Press once to start listening, speak naturally, press again to paste. Esc cancels.",
                    _ => "Hold while speaking, then release to deliver clean text instantly. Esc cancels.",
                };
                surf.draw_text(step_copy, RECT { left: content_x + sc(18), top: cy + sc(50), right: content_x + content_w - sc(18), bottom: cy + sc(74) }, f_hint, (166, 224, 192), win32::DT_LEFT | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS, true);
                cy += hero_h + sc(14);

                // Shortcut & Activation Mode Card
                let card1_h = sc(148);
                surf.fill_round_rect(content_x as f32, cy as f32, content_w as f32, card1_h as f32, sf(12.0), (C_CARD.0, C_CARD.1, C_CARD.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                surf.draw_text("Shortcut & Activation", RECT { left: ix, top: cy + sc(14), right: ix + iw, bottom: cy + sc(34) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                let rec_label = if recording_hotkey { "Press keys…" } else { "Record shortcut…" };
                draw_button(surf, &mut hits, RECT { left: ix, top: cy + sc(44), right: ix + sc(136), bottom: cy + sc(74) }, rec_label, ControlId::RecordHotkey, recording_hotkey, true);
                let presets = [("Ctrl+Win", "ctrl+win"), ("Ctrl+Shift+Space", "ctrl+shift+space"), ("Right Ctrl", "right ctrl"), ("F8", "f8")];
                let mut px = ix + sc(146);
                for (plabel, pval) in presets {
                    let pw = sc((plabel.len() as i32 * 7 + 22).max(54));
                    if px + pw <= ix + iw {
                        let active = draft.hotkey == pval;
                        let r = RECT { left: px, top: cy + sc(44), right: px + pw, bottom: cy + sc(74) };
                        let idx = hits.len();
                        hits.push(HitZone { rect: r, id: ControlId::PresetHotkey(pval) });
                        let hov = hover_idx == Some(idx);
                        let bg = if active { (C_EMERALD_BG.0, C_EMERALD_BG.1, C_EMERALD_BG.2, 255) } else if hov { (30, 42, 48, 255) } else { (C_INPUT_BG.0, C_INPUT_BG.1, C_INPUT_BG.2, 255) };
                        let bd = if active { (C_EMERALD.0, C_EMERALD.1, C_EMERALD.2, 255) } else { (C_BORDER.0, C_BORDER.1, C_BORDER.2, 255) };
                        surf.fill_round_rect(r.left as f32, r.top as f32, r.width() as f32, r.height() as f32, sf(8.0), bg, Some(bd), 1.0);
                        surf.draw_text(plabel, r, f_hint, if active { C_EMERALD } else { C_MUTED }, win32::DT_CENTER | win32::DT_VCENTER | win32::DT_SINGLELINE, true);
                        px += pw + sc(8);
                    }
                }
                let seg_y = cy + sc(90);
                let seg_w = (iw - sc(16)) / 3;
                for (mi, (mlabel, mval)) in [("Hold to talk", "hold"), ("Hold or tap to lock", "hybrid"), ("Press to start / stop", "toggle")].iter().enumerate() {
                    let rx = ix + mi as i32 * (seg_w + sc(8));
                    let r = RECT { left: rx, top: seg_y, right: rx + seg_w, bottom: seg_y + sc(38) };
                    let idx = hits.len();
                    hits.push(HitZone { rect: r, id: ControlId::Mode(mval) });
                    let active = draft.mode == *mval;
                    let hov = hover_idx == Some(idx);
                    let bg = if active { (C_EMERALD_BG.0, C_EMERALD_BG.1, C_EMERALD_BG.2, 255) } else if hov { (30, 42, 48, 255) } else { (C_INPUT_BG.0, C_INPUT_BG.1, C_INPUT_BG.2, 255) };
                    let bd = if active { (C_EMERALD.0, C_EMERALD.1, C_EMERALD.2, 255) } else { (C_BORDER.0, C_BORDER.1, C_BORDER.2, 255) };
                    surf.fill_round_rect(r.left as f32, r.top as f32, r.width() as f32, r.height() as f32, sf(8.0), bg, Some(bd), 1.0);
                    surf.draw_text(mlabel, r, if active { f_bold } else { f_body }, if active { C_TEXT } else { C_MUTED }, win32::DT_CENTER | win32::DT_VCENTER | win32::DT_SINGLELINE, true);
                }
                cy += card1_h + sc(14);

                // Microphone Card (dropdown + Refresh + Test mic + live meter)
                let card2_h = sc(126);
                surf.fill_round_rect(content_x as f32, cy as f32, content_w as f32, card2_h as f32, sf(12.0), (C_CARD.0, C_CARD.1, C_CARD.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                surf.draw_text("Microphone", RECT { left: ix, top: cy + sc(14), right: ix + iw, bottom: cy + sc(34) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                let mic_display = if draft.microphone.is_empty() { "System default" } else { draft.microphone.as_str() };
                let mic_btn_r = RECT { left: ix, top: cy + sc(44), right: ix + iw - sc(184), bottom: cy + sc(74) };
                let mic_idx = hits.len();
                hits.push(HitZone { rect: mic_btn_r, id: ControlId::CycleMic });
                let mic_hov = hover_idx == Some(mic_idx);
                let mic_bg = if mic_hov { (30, 42, 48, 255) } else { (C_INPUT_BG.0, C_INPUT_BG.1, C_INPUT_BG.2, 255) };
                let mic_bd = if mic_hov { (C_BORDER_HI.0, C_BORDER_HI.1, C_BORDER_HI.2, 255) } else { (C_BORDER.0, C_BORDER.1, C_BORDER.2, 255) };
                surf.fill_round_rect(mic_btn_r.left as f32, mic_btn_r.top as f32, mic_btn_r.width() as f32, mic_btn_r.height() as f32, sf(8.0), mic_bg, Some(mic_bd), 1.0);
                surf.draw_text(mic_display, RECT { left: mic_btn_r.left + sc(12), top: mic_btn_r.top, right: mic_btn_r.right - sc(26), bottom: mic_btn_r.bottom }, f_body, C_TEXT, win32::DT_LEFT | win32::DT_VCENTER | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS, true);
                surf.draw_text("▾", RECT { left: mic_btn_r.right - sc(24), top: mic_btn_r.top, right: mic_btn_r.right - sc(6), bottom: mic_btn_r.bottom }, f_body, C_MUTED, win32::DT_CENTER | win32::DT_VCENTER | win32::DT_SINGLELINE, true);
                draw_button(surf, &mut hits, RECT { left: ix + iw - sc(176), top: cy + sc(44), right: ix + iw - sc(98), bottom: cy + sc(74) }, "Refresh", ControlId::RefreshMics, false, !mic_testing);
                draw_button(surf, &mut hits, RECT { left: ix + iw - sc(90), top: cy + sc(44), right: ix + iw, bottom: cy + sc(74) }, if mic_testing { "Stop" } else { "Test mic" }, ControlId::TestMic, mic_testing, true);
                let bar_y = cy + sc(86);
                surf.fill_round_rect(ix as f32, bar_y as f32, iw as f32, sf(8.0), sf(4.0), (C_INPUT_BG.0, C_INPUT_BG.1, C_INPUT_BG.2, 255), None, 0.0);
                if mic_level > 0.01 {
                    let fill_w = (iw as f32 * mic_level.clamp(0.0, 1.0)).max(sf(8.0));
                    surf.fill_round_rect(ix as f32, bar_y as f32, fill_w, sf(8.0), sf(4.0), (C_EMERALD.0, C_EMERALD.1, C_EMERALD.2, 255), None, 0.0);
                }
                surf.draw_text(&mic_status, RECT { left: ix, top: cy + sc(100), right: ix + iw, bottom: cy + sc(118) }, f_hint, C_MUTED, win32::DT_LEFT | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS, true);
                cy += card2_h + sc(14);

                // Recording Feedback & Behavior Card (including Auto-stop after silence pause!)
                let card3_h = if draft.speech_end_enabled { sc(400) } else { sc(356) };
                surf.fill_round_rect(content_x as f32, cy as f32, content_w as f32, card3_h as f32, sf(12.0), (C_CARD.0, C_CARD.1, C_CARD.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                surf.draw_text("Recording Feedback & Behavior", RECT { left: ix, top: cy + sc(14), right: ix + iw, bottom: cy + sc(34) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                draw_toggle_row(surf, &mut hits, ix, cy + sc(44), iw, "Floating waveform pill", "Compact dark-glass audio wave anchored to your active monitor (0% idle CPU).", "indicator");
                draw_toggle_row(surf, &mut hits, ix, cy + sc(94), iw, "Show live draft words in pill", "Display confirmed words beside the waveform while speaking.", "live_preview");
                draw_toggle_row(surf, &mut hits, ix, cy + sc(144), iw, "Type words live while speaking", "Stream confirmed words directly into the focused app; commands still run on release.", "live_typing");
                draw_toggle_row(surf, &mut hits, ix, cy + sc(194), iw, "Play gentle start / stop chimes", "Soft procedural chimes for start, hands-free lock, stop, and errors.", "beep");
                draw_toggle_row(surf, &mut hits, ix, cy + sc(244), iw, "Auto-stop after speech pause", "During an active take, finish automatically after a quiet pause (never opens mic on its own).", "speech_end_enabled");
                let mut next_row_y = cy + sc(294);
                if draft.speech_end_enabled {
                    surf.draw_text("Pause duration:", RECT { left: ix, top: next_row_y + sc(4), right: ix + sc(116), bottom: next_row_y + sc(30) }, f_hint, C_MUTED, win32::DT_LEFT | win32::DT_VCENTER | win32::DT_SINGLELINE, true);
                    let mut bx = ix + sc(118);
                    for (lbl, ms) in [("0.8s", 800u32), ("1.2s", 1200), ("1.8s", 1800), ("2.5s", 2500)] {
                        let bw = sc(58);
                        let r = RECT { left: bx, top: next_row_y, right: bx + bw, bottom: next_row_y + sc(30) };
                        let idx = hits.len();
                        hits.push(HitZone { rect: r, id: ControlId::PauseMs(ms) });
                        let act = draft.speech_end_pause_ms == ms;
                        let hov = hover_idx == Some(idx);
                        let bg = if act { (C_EMERALD_BG.0, C_EMERALD_BG.1, C_EMERALD_BG.2, 255) } else if hov { (30, 42, 48, 255) } else { (C_INPUT_BG.0, C_INPUT_BG.1, C_INPUT_BG.2, 255) };
                        let bd = if act { (C_EMERALD.0, C_EMERALD.1, C_EMERALD.2, 255) } else { (C_BORDER.0, C_BORDER.1, C_BORDER.2, 255) };
                        surf.fill_round_rect(r.left as f32, r.top as f32, r.width() as f32, r.height() as f32, sf(7.0), bg, Some(bd), 1.0);
                        surf.draw_text(lbl, r, f_hint, if act { C_EMERALD } else { C_MUTED }, win32::DT_CENTER | win32::DT_VCENTER | win32::DT_SINGLELINE, true);
                        bx += bw + sc(8);
                    }
                    next_row_y += sc(44);
                }
                draw_toggle_row(surf, &mut hits, ix, next_row_y, iw, "Start Utterleaf when I sign in to Windows", "Launch silently to the system tray on login.", "start_at_login");
                cy += card3_h + sc(14);

                // Output Style Card
                let card4_h = sc(90);
                surf.fill_round_rect(content_x as f32, cy as f32, content_w as f32, card4_h as f32, sf(12.0), (C_CARD.0, C_CARD.1, C_CARD.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                surf.draw_text("Output Style", RECT { left: ix, top: cy + sc(14), right: ix + iw, bottom: cy + sc(34) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                let ow = (iw - sc(10)) / 2;
                for (oi, (olabel, oval)) in [("Prose", "prose"), ("Markdown (headings & lists)", "markdown")].iter().enumerate() {
                    let rx = ix + oi as i32 * (ow + sc(10));
                    let r = RECT { left: rx, top: cy + sc(44), right: rx + ow, bottom: cy + sc(76) };
                    let idx = hits.len();
                    hits.push(HitZone { rect: r, id: ControlId::OutputFormat(oval) });
                    let active = draft.output_format == *oval;
                    let hov = hover_idx == Some(idx);
                    let bg = if active { (C_EMERALD_BG.0, C_EMERALD_BG.1, C_EMERALD_BG.2, 255) } else if hov { (30, 42, 48, 255) } else { (C_INPUT_BG.0, C_INPUT_BG.1, C_INPUT_BG.2, 255) };
                    let bd = if active { (C_EMERALD.0, C_EMERALD.1, C_EMERALD.2, 255) } else { (C_BORDER.0, C_BORDER.1, C_BORDER.2, 255) };
                    surf.fill_round_rect(r.left as f32, r.top as f32, r.width() as f32, r.height() as f32, sf(8.0), bg, Some(bd), 1.0);
                    surf.draw_text(olabel, r, if active { f_bold } else { f_body }, if active { C_TEXT } else { C_MUTED }, win32::DT_CENTER | win32::DT_VCENTER | win32::DT_SINGLELINE, true);
                }
                cy += card4_h + sc(24);
            }
            Page::Vocabulary => {
                draw_header(surf, &mut cy, "CUSTOMIZATION", "Vocabulary & Snippets", "Teach Utterleaf names, acronyms, and instant multi-line voice expansions.");

                let c1 = sc(192);
                surf.fill_round_rect(content_x as f32, cy as f32, content_w as f32, c1 as f32, sf(12.0), (C_CARD.0, C_CARD.1, C_CARD.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                surf.draw_text("Text Cleanup", RECT { left: ix, top: cy + sc(14), right: ix + iw, bottom: cy + sc(34) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                draw_toggle_row(surf, &mut hits, ix, cy + sc(42), iw, "Clean up dictated text", "Punctuation, capitalization, vocabulary, and voice commands. Turn off for raw model text.", "text_cleanup");
                draw_toggle_row(surf, &mut hits, ix, cy + sc(92), iw, "Remove filler words", "Automatically strip spoken “um”, “uh”, “erm”, and “hmm”.", "remove_fillers");
                draw_toggle_row(surf, &mut hits, ix, cy + sc(142), iw, "Follow spoken self-corrections", "Apply phrases like “no wait” and “I mean” locally.", "fix_corrections");
                cy += c1 + sc(14);

                let c2 = sc(166);
                surf.fill_round_rect(content_x as f32, cy as f32, content_w as f32, c2 as f32, sf(12.0), (C_CARD.0, C_CARD.1, C_CARD.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                surf.draw_text("Personal Vocabulary", RECT { left: ix, top: cy + sc(14), right: ix + iw, bottom: cy + sc(34) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                surf.draw_text("One replacement per line: spoken = written (e.g. utter leaf = Utterleaf)", RECT { left: ix, top: cy + sc(35), right: ix + iw, bottom: cy + sc(52) }, f_hint, C_MUTED, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                surf.fill_round_rect(ix as f32, (cy + sc(56)) as f32, iw as f32, sc(94) as f32, sf(8.0), (C_INPUT_BG.0, C_INPUT_BG.1, C_INPUT_BG.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                if vocab_empty && self.edit_vocab.is_null() {
                    surf.draw_text("utter leaf = Utterleaf\nparakeet = Parakeet", RECT { left: ix + sc(12), top: cy + sc(66), right: ix + iw - sc(12), bottom: cy + sc(142) }, f_hint, (84, 102, 96), win32::DT_LEFT, true);
                }
                let vocab_rc = RECT { left: ix + sc(6), top: cy + sc(62), right: ix + iw - sc(6), bottom: cy + sc(144) };
                if vocab_rc.bottom > sc(10) && vocab_rc.top < content_bottom - sc(10) {
                    edit_positions[0].1 = Some(vocab_rc);
                }
                cy += c2 + sc(14);

                let c3 = sc(166);
                surf.fill_round_rect(content_x as f32, cy as f32, content_w as f32, c3 as f32, sf(12.0), (C_CARD.0, C_CARD.1, C_CARD.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                surf.draw_text("Voice Snippets", RECT { left: ix, top: cy + sc(14), right: ix + iw, bottom: cy + sc(34) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                surf.draw_text("Say “snippet <trigger>” to expand verbatim. One per line: trigger = expansion (\\n for newlines)", RECT { left: ix, top: cy + sc(35), right: ix + iw, bottom: cy + sc(52) }, f_hint, C_MUTED, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                surf.fill_round_rect(ix as f32, (cy + sc(56)) as f32, iw as f32, sc(94) as f32, sf(8.0), (C_INPUT_BG.0, C_INPUT_BG.1, C_INPUT_BG.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                if snippets_empty && self.edit_snippets.is_null() {
                    surf.draw_text("standup = Yesterday:\\nToday:\\nBlockers:", RECT { left: ix + sc(12), top: cy + sc(66), right: ix + iw - sc(12), bottom: cy + sc(142) }, f_hint, (84, 102, 96), win32::DT_LEFT, true);
                }
                let snip_rc = RECT { left: ix + sc(6), top: cy + sc(62), right: ix + iw - sc(6), bottom: cy + sc(144) };
                if snip_rc.bottom > sc(10) && snip_rc.top < content_bottom - sc(10) {
                    edit_positions[1].1 = Some(snip_rc);
                }
                cy += c3 + sc(14);

                let c4 = sc(148);
                surf.fill_round_rect(content_x as f32, cy as f32, content_w as f32, c4 as f32, sf(12.0), (C_CARD.0, C_CARD.1, C_CARD.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                surf.draw_text("Try It Out", RECT { left: ix, top: cy + sc(14), right: ix + iw, bottom: cy + sc(34) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                surf.fill_round_rect(ix as f32, (cy + sc(42)) as f32, (iw - sc(122)) as f32, sc(34) as f32, sf(8.0), (C_INPUT_BG.0, C_INPUT_BG.1, C_INPUT_BG.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                let samp_rc = RECT { left: ix + sc(6), top: cy + sc(48), right: ix + iw - sc(128), bottom: cy + sc(70) };
                if samp_rc.bottom > sc(10) && samp_rc.top < content_bottom - sc(10) {
                    edit_positions[2].1 = Some(samp_rc);
                }
                draw_button(surf, &mut hits, RECT { left: ix + iw - sc(112), top: cy + sc(42), right: ix + iw, bottom: cy + sc(76) }, "Preview", ControlId::RunPreview, false, true);
                surf.fill_round_rect(ix as f32, (cy + sc(88)) as f32, iw as f32, sc(42) as f32, sf(8.0), (C_EMERALD_BG.0, C_EMERALD_BG.1, C_EMERALD_BG.2, 255), Some((C_EMERALD_BD.0, C_EMERALD_BD.1, C_EMERALD_BD.2, 255)), 1.0);
                surf.draw_text(&preview_output, RECT { left: ix + sc(12), top: cy + sc(92), right: ix + iw - sc(12), bottom: cy + sc(126) }, f_body, C_TEXT, win32::DT_LEFT | win32::DT_VCENTER | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS, true);
                cy += c4 + sc(24);
            }
            Page::Commands => {
                draw_header(surf, &mut cy, "REFERENCE", "Voice Commands", "Spoken commands run 100% locally as deterministic text rules — zero cloud calls.");
                let cmds = [
                    ("“Scratch that” / “Scratch that, [replacement]”", "Discard the current take, or remove/replace the previous dictation within 2 minutes in the same window."),
                    ("“Correct [old] to [new]”", "Replace the last occurrence of a word or phrase in your previous dictation cleanly."),
                    ("“Snippet [trigger]”", "Insert a saved multi-line voice snippet verbatim from Vocabulary & Snippets."),
                    ("“Camel / snake / kebab / pascal case …”", "Format the spoken identifier cleanly (camelCase, snake_case, kebab-case, PascalCase) without mangling prose."),
                    ("“Make a bulleted / numbered list …”", "Separate items with “bullet point”, “next bullet point”, or “first / second / third”."),
                    ("“Make this shorter” / “Make it more professional”", "Trim hedges or expand contractions locally without altering your meaning."),
                    ("“New paragraph” / “New line” / “Comma” / “Question mark”", "Insert breaks and punctuation naturally; spoken questions also auto-receive “?”."),
                ];
                for (title, desc) in cmds {
                    let ch = sc(68);
                    surf.fill_round_rect(content_x as f32, cy as f32, content_w as f32, ch as f32, sf(10.0), (C_CARD.0, C_CARD.1, C_CARD.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                    surf.draw_text(title, RECT { left: ix, top: cy + sc(12), right: ix + iw, bottom: cy + sc(32) }, f_bold, C_EMERALD, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                    surf.draw_text(desc, RECT { left: ix, top: cy + sc(34), right: ix + iw, bottom: cy + sc(60) }, f_hint, C_MUTED, win32::DT_LEFT | win32::DT_WORDBREAK, true);
                    cy += ch + sc(10);
                }
                cy += sc(16);
            }
            Page::SpeechPrivacy => {
                draw_header(surf, &mut cy, "ENGINE & PRIVACY", "Speech & Privacy", "Direct ONNX Runtime C-API inference — fast CPU execution, zero VRAM, zero telemetry.");

                // Model selection + explicit WinHTTP download card
                let extra_dl_h = if dl.active || dl.error.is_some() { sc(54) } else { 0 };
                let mc_h = sc(216) + extra_dl_h;
                surf.fill_round_rect(content_x as f32, cy as f32, content_w as f32, mc_h as f32, sf(12.0), (C_CARD.0, C_CARD.1, C_CARD.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                surf.draw_text("Local Parakeet ONNX Models", RECT { left: ix, top: cy + sc(14), right: ix + iw - sc(120), bottom: cy + sc(34) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                draw_button(surf, &mut hits, RECT { left: ix + iw - sc(98), top: cy + sc(10), right: ix + iw, bottom: cy + sc(38) }, "Refresh", ControlId::RefreshModels, false, !dl.active);

                let models = [
                    ("parakeet-v2", "Parakeet TDT v2 · English", "NVIDIA NeMo Conformer TDT 0.6B int8 · fast CPU execution", v2_installed, v2_size.as_str()),
                    ("parakeet-v3", "Parakeet TDT v3 · Multilingual (25 languages)", "NVIDIA NeMo Conformer TDT 0.6B int8 multilingual pack", v3_installed, v3_size.as_str()),
                ];
                for (mi, &(id, name, desc, installed, sz_lbl)) in models.iter().enumerate() {
                    let my = cy + sc(48) + mi as i32 * sc(76);
                    let r = RECT { left: ix, top: my, right: ix + iw, bottom: my + sc(66) };
                    let idx = hits.len();
                    hits.push(HitZone { rect: r, id: ControlId::SelectModel(id) });
                    let selected = draft.model == id;
                    let hov = hover_idx == Some(idx);
                    let bg = if selected { (C_EMERALD_BG.0, C_EMERALD_BG.1, C_EMERALD_BG.2, 255) } else if hov { (28, 39, 45, 255) } else { (C_INPUT_BG.0, C_INPUT_BG.1, C_INPUT_BG.2, 255) };
                    let bd = if selected { (C_EMERALD.0, C_EMERALD.1, C_EMERALD.2, 255) } else { (C_BORDER.0, C_BORDER.1, C_BORDER.2, 255) };
                    surf.fill_round_rect(r.left as f32, r.top as f32, r.width() as f32, r.height() as f32, sf(10.0), bg, Some(bd), 1.0);
                    surf.draw_text(name, RECT { left: r.left + sc(14), top: r.top + sc(10), right: r.right - sc(160), bottom: r.top + sc(30) }, f_bold, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                    surf.draw_text(desc, RECT { left: r.left + sc(14), top: r.top + sc(34), right: r.right - sc(130), bottom: r.top + sc(54) }, f_hint, C_MUTED, win32::DT_LEFT | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS, true);
                    if installed {
                        let badge = format!("{sz_lbl} · INSTALLED");
                        surf.draw_text(&badge, RECT { left: r.right - sc(164), top: r.top + sc(12), right: r.right - sc(14), bottom: r.top + sc(30) }, f_eyebrow, C_EMERALD, win32::DT_RIGHT | win32::DT_SINGLELINE, true);
                    } else {
                        draw_button(
                            surf,
                            &mut hits,
                            RECT { left: r.right - sc(116), top: r.top + sc(18), right: r.right - sc(12), bottom: r.top + sc(48) },
                            "Download…",
                            ControlId::DownloadModel(id),
                            false,
                            !dl.active,
                        );
                    }
                }
                if dl.active {
                    let dy = cy + sc(204);
                    surf.draw_text(&dl.label, RECT { left: ix, top: dy, right: ix + iw - sc(96), bottom: dy + sc(20) }, f_hint, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS, true);
                    draw_button(surf, &mut hits, RECT { left: ix + iw - sc(86), top: dy, right: ix + iw, bottom: dy + sc(28) }, "Cancel", ControlId::CancelDownload, false, true);
                    let py = dy + sc(26);
                    let pw = iw - sc(98);
                    surf.fill_round_rect(ix as f32, py as f32, pw as f32, sf(7.0), sf(3.5), (C_INPUT_BG.0, C_INPUT_BG.1, C_INPUT_BG.2, 255), None, 0.0);
                    let fw = (pw as f32 * dl.fraction.clamp(0.02, 1.0)).max(sf(10.0));
                    surf.fill_round_rect(ix as f32, py as f32, fw, sf(7.0), sf(3.5), (C_EMERALD.0, C_EMERALD.1, C_EMERALD.2, 255), None, 0.0);
                } else if let Some(err) = &dl.error {
                    let dy = cy + sc(206);
                    surf.draw_text(err, RECT { left: ix, top: dy, right: ix + iw, bottom: dy + sc(36) }, f_hint, C_CORAL, win32::DT_LEFT | win32::DT_WORDBREAK, true);
                }
                cy += mc_h + sc(14);

                // Runtime & Live Performance Telemetry Card
                let rt_h = sc(96);
                surf.fill_round_rect(content_x as f32, cy as f32, content_w as f32, rt_h as f32, sf(12.0), (C_CARD.0, C_CARD.1, C_CARD.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                surf.draw_text("ONNX Runtime C-API Engine", RECT { left: ix, top: cy + sc(14), right: ix + iw, bottom: cy + sc(34) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                let rt_msg = if ort_found {
                    if let Some(st) = &live_stats && !st.ort_version.is_empty() {
                        format!("onnxruntime.dll v{} active · zero-allocation persistent TDT decoder.", st.ort_version)
                    } else {
                        "onnxruntime.dll detected locally · ready for direct zero-copy inference.".to_string()
                    }
                } else {
                    "onnxruntime.dll not found · place next to utterleaf-rs.exe or set ort_path in config.toml.".to_string()
                };
                surf.draw_text(&rt_msg, RECT { left: ix, top: cy + sc(38), right: ix + iw, bottom: cy + sc(56) }, f_hint, if ort_found { C_EMERALD } else { C_AMBER }, win32::DT_LEFT | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS, true);
                let perf_msg = match &live_stats {
                    Some(st) if st.session_takes > 0 => format!(
                        "Loaded: {}   ·   Last decode: {} ms ({:.1}x real-time)   ·   Session takes: {}",
                        st.loaded_model, st.last_decode_ms, st.last_rtf, st.session_takes
                    ),
                    Some(st) if !st.loaded_model.is_empty() => {
                        format!("Loaded: {}   ·   Ready for first take", st.loaded_model)
                    }
                    _ => "Standby · Metrics appear after first take in this session.".to_string(),
                };
                surf.draw_text(&perf_msg, RECT { left: ix, top: cy + sc(62), right: ix + iw, bottom: cy + sc(82) }, f_mono, C_MUTED, win32::DT_LEFT | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS, true);
                cy += rt_h + sc(14);

                // Privacy & Reset Card
                let pc_h = sc(196);
                surf.fill_round_rect(content_x as f32, cy as f32, content_w as f32, pc_h as f32, sf(12.0), (C_CARD.0, C_CARD.1, C_CARD.2, 255), Some((C_BORDER.0, C_BORDER.1, C_BORDER.2, 255)), 1.0);
                surf.draw_text("Privacy & Safeguards", RECT { left: ix, top: cy + sc(14), right: ix + iw, bottom: cy + sc(34) }, f_section, C_TEXT, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                draw_toggle_row(surf, &mut hits, ix, cy + sc(44), iw, "Restore clipboard after pasting", "Keep your previous clipboard text intact once dictation is pasted.", "restore_clipboard");
                draw_toggle_row(surf, &mut hits, ix, cy + sc(94), iw, "Allow explicit model downloads", "Off by default. Utterleaf never opens a network socket without permission.", "allow_network");
                draw_button(surf, &mut hits, RECT { left: ix, top: cy + sc(150), right: ix + sc(168), bottom: cy + sc(182) }, "Reset to defaults…", ControlId::ResetDefaults, false, true);
                surf.draw_text("Preserves vocabulary, snippets & models.", RECT { left: ix + sc(180), top: cy + sc(156), right: ix + iw, bottom: cy + sc(176) }, f_hint, C_MUTED, win32::DT_LEFT | win32::DT_SINGLELINE, true);
                cy += pc_h + sc(24);
            }
        }

        let total_content_h = cy + scroll_y;
        self.max_scroll = (total_content_h - content_bottom).max(0);
        if self.scroll_y > self.max_scroll {
            self.scroll_y = self.max_scroll;
        }

        if self.max_scroll > 0 {
            let track_h = (content_bottom - sc(20)).max(sc(40)) as f32;
            let frac = content_bottom as f32 / (total_content_h.max(1) as f32);
            let thumb_h = (track_h * frac).clamp(sf(32.0), track_h);
            let progress = self.scroll_y as f32 / self.max_scroll as f32;
            let thumb_y = sf(10.0) + progress * (track_h - thumb_h);
            surf.fill_round_rect((w - sc(10)) as f32, thumb_y, sf(5.0), thumb_h, sf(2.5), (58, 76, 84, 210), None, 0.0);
        }

        // 4. Sticky Footer Bar
        let fy = h - footer_h;
        surf.fill_round_rect(0.0, fy as f32, w as f32, footer_h as f32, 0.0, (C_SIDEBAR.0, C_SIDEBAR.1, C_SIDEBAR.2, 255), None, 0.0);
        surf.fill_round_rect(0.0, fy as f32, w as f32, 1.0, 0.0, (C_BORDER.0, C_BORDER.1, C_BORDER.2, 255), None, 0.0);
        let status_col = if status_error { C_CORAL } else if dirty { C_AMBER } else { C_MUTED };
        surf.draw_text(&status, RECT { left: sc(22), top: fy, right: w - sc(248), bottom: h }, f_hint, status_col, win32::DT_LEFT | win32::DT_VCENTER | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS, true);
        draw_button(surf, &mut hits, RECT { left: w - sc(230), top: fy + sc(14), right: w - sc(144), bottom: fy + sc(48) }, "Close", ControlId::Close, false, true);
        draw_button(surf, &mut hits, RECT { left: w - sc(132), top: fy + sc(14), right: w - sc(20), bottom: fy + sc(48) }, "Save changes", ControlId::Save, true, dirty);

        self.hits = hits;

        unsafe {
            for (ehwnd, maybe_rc) in edit_positions {
                if ehwnd.is_null() {
                    continue;
                }
                if let Some(rc) = maybe_rc {
                    win32::MoveWindow(ehwnd, rc.left, rc.top, rc.width(), rc.height(), 1);
                    win32::ShowWindow(ehwnd, win32::SW_SHOW);
                } else {
                    win32::ShowWindow(ehwnd, win32::SW_HIDE);
                }
            }
        }
    }

    fn activate(&mut self, hwnd: HWND, id: ControlId) {
        match id {
            ControlId::Nav(p) => {
                if self.page == Page::Vocabulary && p != Page::Vocabulary {
                    self.sync_edits_from_hwnds();
                }
                self.page = p;
                self.scroll_y = 0;
                self.hover_idx = None;
                self.recording_hotkey = false;
                self.refresh_status_line();
            }
            ControlId::RecordHotkey => {
                self.recording_hotkey = !self.recording_hotkey;
                self.captured_mods.clear();
                self.refresh_status_line();
            }
            ControlId::PresetHotkey(hk) => {
                self.recording_hotkey = false;
                self.draft.hotkey = hk.to_string();
                self.refresh_status_line();
            }
            ControlId::Mode(m) => {
                self.draft.mode = m.to_string();
                self.refresh_status_line();
            }
            ControlId::CycleMic => {
                if !self.mics.is_empty() {
                    let cur = if self.draft.microphone.is_empty() { "System default" } else { self.draft.microphone.as_str() };
                    let pos = self.mics.iter().position(|m| m == cur).unwrap_or(0);
                    let next = &self.mics[(pos + 1) % self.mics.len()];
                    self.draft.microphone = if next == "System default" { String::new() } else { next.clone() };
                    self.refresh_status_line();
                }
            }
            ControlId::RefreshMics => {
                let mut mics = vec!["System default".to_string()];
                for dev in audio::list_input_devices() {
                    if !mics.contains(&dev) {
                        mics.push(dev);
                    }
                }
                self.mics = mics;
                self.mic_status = format!("Refreshed · {} device(s) detected.", self.mics.len().saturating_sub(1));
            }
            ControlId::TestMic => {
                self.toggle_mic_test();
                unsafe { win32::SetTimer(hwnd, TIMER_UI_ANIM, 16, std::ptr::null()); }
            }
            ControlId::PauseMs(ms) => {
                self.draft.speech_end_pause_ms = ms;
                self.refresh_status_line();
            }
            ControlId::OutputFormat(fmt) => {
                self.draft.output_format = fmt.to_string();
                self.refresh_status_line();
            }
            ControlId::Toggle(key) => {
                self.flip_toggle(key);
                unsafe { win32::SetTimer(hwnd, TIMER_UI_ANIM, 16, std::ptr::null()); }
            }
            ControlId::SelectModel(m) => {
                self.draft.model = m.to_string();
                self.refresh_status_line();
            }
            ControlId::DownloadModel(m) => self.start_download(hwnd, m),
            ControlId::CancelDownload => {
                self.dl_cancel.store(true, Ordering::Release);
            }
            ControlId::RefreshModels => {
                self.refresh_models();
                self.status = "Local model & ONNX runtime status refreshed.".to_string();
                self.status_error = false;
            }
            ControlId::RunPreview => self.run_preview(),
            ControlId::ResetDefaults => {
                self.reset_defaults();
                unsafe { win32::SetTimer(hwnd, TIMER_UI_ANIM, 16, std::ptr::null()); }
            }
            ControlId::Close => unsafe {
                let _ = win32::PostMessageW(hwnd, win32::WM_CLOSE, 0, 0);
            },
            ControlId::Save => self.save(),
        }
    }

    fn handle_hotkey_capture_key(&mut self, vk: u16, is_down: bool) -> bool {
        if !self.recording_hotkey {
            return false;
        }
        if is_down && vk == win32::VK_ESCAPE {
            self.recording_hotkey = false;
            self.captured_mods.clear();
            self.refresh_status_line();
            return true;
        }
        if let Some((tok, is_mod)) = vk_to_hotkey_part(vk) {
            if is_down {
                if is_mod {
                    if !self.captured_mods.contains(&tok) {
                        self.captured_mods.push(tok);
                    }
                } else {
                    let mut parts: Vec<&str> = self
                        .captured_mods
                        .iter()
                        .map(|m| m.strip_prefix("right ").unwrap_or(m))
                        .collect();
                    parts.push(tok);
                    self.draft.hotkey = parts.join("+");
                    self.recording_hotkey = false;
                    self.captured_mods.clear();
                    self.refresh_status_line();
                }
            } else if !self.captured_mods.is_empty() {
                let combo = if self.captured_mods.len() == 1 {
                    self.captured_mods[0].to_string()
                } else {
                    self.captured_mods
                        .iter()
                        .map(|m| m.strip_prefix("right ").unwrap_or(m))
                        .collect::<Vec<_>>()
                        .join("+")
                };
                self.draft.hotkey = combo;
                self.recording_hotkey = false;
                self.captured_mods.clear();
                self.refresh_status_line();
            }
            return true;
        }
        true
    }
}

impl Drop for SettingsState {
    fn drop(&mut self) {
        self.mic_stop.store(true, Ordering::Release);
        self.dl_cancel.store(true, Ordering::Release);
        self.fonts.destroy();
        unsafe {
            if !self.edit_brush.is_null() {
                win32::DeleteObject(self.edit_brush);
            }
        }
    }
}

#[inline]
pub fn scale_px(px: i32, dpi: u32) -> i32 {
    ((px as f32 * dpi.max(96) as f32) / 96.0).round() as i32
}

fn vk_to_hotkey_part(vk: u16) -> Option<(&'static str, bool)> {
    match vk {
        win32::VK_LCONTROL | win32::VK_CONTROL => Some(("ctrl", true)),
        win32::VK_RCONTROL => Some(("right ctrl", true)),
        win32::VK_LMENU | win32::VK_MENU => Some(("alt", true)),
        win32::VK_RMENU => Some(("right alt", true)),
        win32::VK_LSHIFT | win32::VK_SHIFT => Some(("shift", true)),
        win32::VK_RSHIFT => Some(("right shift", true)),
        win32::VK_LWIN | win32::VK_RWIN => Some(("win", true)),
        win32::VK_SPACE => Some(("space", false)),
        win32::VK_TAB => Some(("tab", false)),
        0x70 => Some(("f1", false)),
        0x71 => Some(("f2", false)),
        0x72 => Some(("f3", false)),
        0x73 => Some(("f4", false)),
        0x74 => Some(("f5", false)),
        0x75 => Some(("f6", false)),
        0x76 => Some(("f7", false)),
        0x77 => Some(("f8", false)),
        0x78 => Some(("f9", false)),
        0x79 => Some(("f10", false)),
        0x7A => Some(("f11", false)),
        0x7B => Some(("f12", false)),
        0x30..=0x39 | 0x41..=0x5A => {
            const ALPHA: [&str; 36] = [
                "0","1","2","3","4","5","6","7","8","9",
                "a","b","c","d","e","f","g","h","i","j","k","l","m",
                "n","o","p","q","r","s","t","u","v","w","x","y","z",
            ];
            let idx = if vk <= 0x39 { (vk - 0x30) as usize } else { 10 + (vk - 0x41) as usize };
            Some((ALPHA[idx], false))
        }
        _ => None,
    }
}

fn read_edit_text(hwnd: HWND) -> String {
    unsafe {
        let len = win32::GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = win32::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if got <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..got as usize]).replace("\r\n", "\n")
    }
}

fn set_edit_text(hwnd: HWND, text: &str) {
    let crlf = text.replace("\r\n", "\n").replace('\n', "\r\n");
    let w = win32::to_wide(&crlf);
    unsafe { win32::SetWindowTextW(hwnd, w.as_ptr()); }
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: win32::WPARAM,
    lparam: win32::LPARAM,
) -> win32::LRESULT {
    let ptr = unsafe { win32::GetWindowLongPtrW(hwnd, win32::GWLP_USERDATA) } as *mut SettingsState;
    if !ptr.is_null() {
        let st = unsafe { &mut *ptr };
        match msg {
            win32::WM_ERASEBKGND => return 1,
            win32::WM_DPICHANGED => unsafe {
                let new_dpi = (wparam & 0xFFFF) as u32;
                st.set_dpi(new_dpi);
                if lparam != 0 {
                    let suggested = &*(lparam as *const RECT);
                    win32::SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        suggested.left,
                        suggested.top,
                        suggested.width(),
                        suggested.height(),
                        0x0004 | 0x0010, // SWP_NOZORDER | SWP_NOACTIVATE
                    );
                }
                win32::InvalidateRect(hwnd, std::ptr::null(), 0);
                return 0;
            },
            win32::WM_GETMINMAXINFO => unsafe {
                let mmi = &mut *(lparam as *mut win32::MINMAXINFO);
                mmi.pt_min_track_size.x = st.s(760);
                mmi.pt_min_track_size.y = st.s(560);
                return 0;
            },
            win32::WM_SIZE => {
                unsafe { win32::InvalidateRect(hwnd, std::ptr::null(), 0); }
                return 0;
            }
            win32::WM_PAINT => unsafe {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = win32::BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                win32::GetClientRect(hwnd, &mut rc);
                st.render(rc.width(), rc.height());
                if let Some(buf) = &st.backbuf {
                    win32::BitBlt(hdc, 0, 0, buf.width, buf.height, buf.hdc, 0, 0, win32::SRCCOPY);
                }
                win32::EndPaint(hwnd, &ps);
                return 0;
            },
            win32::WM_TIMER => {
                let more = st.step_animations();
                if !more {
                    unsafe { win32::KillTimer(hwnd, TIMER_UI_ANIM); }
                }
                unsafe { win32::InvalidateRect(hwnd, std::ptr::null(), 0); }
                return 0;
            }
            win32::WM_MOUSEMOVE => {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                let next_hover = st.hits.iter().rposition(|h| h.rect.contains(x, y));
                if next_hover != st.hover_idx {
                    st.hover_idx = next_hover;
                    unsafe {
                        let mut tme = win32::TRACKMOUSEEVENT {
                            cb_size: std::mem::size_of::<win32::TRACKMOUSEEVENT>() as u32,
                            dw_flags: win32::TME_LEAVE,
                            hwnd_track: hwnd,
                            dw_hover_time: 0,
                        };
                        win32::TrackMouseEvent(&mut tme);
                        win32::InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                }
                return 0;
            }
            win32::WM_MOUSELEAVE => {
                if st.hover_idx.is_some() || st.pressed_idx.is_some() {
                    st.hover_idx = None;
                    st.pressed_idx = None;
                    unsafe { win32::InvalidateRect(hwnd, std::ptr::null(), 0); }
                }
                return 0;
            }
            win32::WM_SETCURSOR => {
                if (lparam & 0xFFFF) == 1 {
                    let cur_id = if st.hover_idx.is_some() { win32::IDC_HAND } else { win32::IDC_ARROW };
                    unsafe { win32::SetCursor(win32::LoadCursorW(std::ptr::null_mut(), cur_id as *const u16)); }
                    return 1;
                }
            }
            win32::WM_LBUTTONDOWN => {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                unsafe { win32::SetFocus(hwnd); }
                st.pressed_idx = st.hits.iter().rposition(|h| h.rect.contains(x, y));
                unsafe { win32::InvalidateRect(hwnd, std::ptr::null(), 0); }
                return 0;
            }
            win32::WM_LBUTTONUP => {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                let hit = st.hits.iter().rposition(|h| h.rect.contains(x, y));
                let clicked = if hit.is_some() && hit == st.pressed_idx {
                    hit.map(|i| st.hits[i].id.clone())
                } else {
                    None
                };
                st.pressed_idx = None;
                if let Some(id) = clicked {
                    st.activate(hwnd, id);
                }
                unsafe { win32::InvalidateRect(hwnd, std::ptr::null(), 0); }
                return 0;
            }
            win32::WM_MOUSEWHEEL => {
                let delta = ((wparam >> 16) & 0xFFFF) as i16 as i32;
                let step = -(delta / 120) * st.s(48);
                let next = (st.scroll_y + step).clamp(0, st.max_scroll);
                if next != st.scroll_y {
                    st.scroll_y = next;
                    unsafe { win32::InvalidateRect(hwnd, std::ptr::null(), 0); }
                }
                return 0;
            }
            win32::WM_KEYDOWN | win32::WM_SYSKEYDOWN => {
                let vk = (wparam & 0xFFFF) as u16;
                if st.recording_hotkey {
                    st.handle_hotkey_capture_key(vk, true);
                    unsafe { win32::InvalidateRect(hwnd, std::ptr::null(), 0); }
                    return 0;
                }
                if vk == win32::VK_ESCAPE {
                    unsafe { let _ = win32::PostMessageW(hwnd, win32::WM_CLOSE, 0, 0); }
                    return 0;
                }
                let ctrl = unsafe { (win32::GetAsyncKeyState(win32::VK_CONTROL as i32) as u16 & 0x8000) != 0 };
                let alt = unsafe { (win32::GetAsyncKeyState(win32::VK_MENU as i32) as u16 & 0x8000) != 0 };
                if ctrl && vk == b'S' as u16 {
                    st.save();
                    unsafe { win32::InvalidateRect(hwnd, std::ptr::null(), 0); }
                    return 0;
                }
                if alt {
                    let target_page = match vk {
                        0x31 => Some(Page::Dictation),
                        0x32 => Some(Page::Vocabulary),
                        0x33 => Some(Page::Commands),
                        0x34 => Some(Page::SpeechPrivacy),
                        _ => None,
                    };
                    if let Some(p) = target_page {
                        st.activate(hwnd, ControlId::Nav(p));
                        unsafe { win32::InvalidateRect(hwnd, std::ptr::null(), 0); }
                        return 0;
                    }
                }
            }
            win32::WM_KEYUP | win32::WM_SYSKEYUP => {
                let vk = (wparam & 0xFFFF) as u16;
                if st.recording_hotkey {
                    st.handle_hotkey_capture_key(vk, false);
                    unsafe { win32::InvalidateRect(hwnd, std::ptr::null(), 0); }
                    return 0;
                }
            }
            win32::WM_COMMAND => {
                let code = ((wparam >> 16) & 0xFFFF) as u16;
                if code == win32::EN_CHANGE {
                    st.sync_edits_from_hwnds();
                    st.refresh_status_line();
                    unsafe { win32::InvalidateRect(hwnd, std::ptr::null(), 0); }
                }
                return 0;
            }
            win32::WM_CTLCOLOREDIT | win32::WM_CTLCOLORSTATIC => unsafe {
                let hdc = wparam as win32::HDC;
                win32::SetTextColor(hdc, win32::rgb(C_TEXT.0, C_TEXT.1, C_TEXT.2));
                win32::SetBkColor(hdc, win32::rgb(C_INPUT_BG.0, C_INPUT_BG.1, C_INPUT_BG.2));
                return st.edit_brush as win32::LRESULT;
            },
            win32::WM_CLOSE => {
                st.sync_edits_from_hwnds();
                if st.is_dirty() {
                    let msg = win32::to_wide("You have unsaved changes. Close without saving?");
                    let title = win32::to_wide("Discard unsaved changes?");
                    let ans = unsafe { win32::MessageBoxW(hwnd, msg.as_ptr(), title.as_ptr(), 0x0000_0024) };
                    if ans != 6 {
                        return 0;
                    }
                }
                unsafe { win32::DestroyWindow(hwnd); }
                return 0;
            }
            win32::WM_DESTROY => {
                unsafe {
                    win32::KillTimer(hwnd, TIMER_UI_ANIM);
                    win32::PostQuitMessage(0);
                }
                return 0;
            }
            _ => {}
        }
    }
    unsafe { win32::DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub fn run_settings_window(
    cfg: Config,
    runtime_stats: Option<Arc<Mutex<RuntimeStats>>>,
    on_saved: Option<Box<dyn Fn(&Config, &str, &str) + Send>>,
) {
    unsafe {
        let hinst = win32::GetModuleHandleW(std::ptr::null());
        let cls_name = win32::to_wide("UtterleafRustSettingsV1");
        let icon = tray::create_brand_icon(tray::TrayStatus::Ready);
        let wc = win32::WNDCLASSEXW {
            cb_size: std::mem::size_of::<win32::WNDCLASSEXW>() as u32,
            style: win32::CS_HREDRAW | win32::CS_VREDRAW,
            lpfn_wnd_proc: Some(settings_wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: hinst,
            h_icon: icon,
            h_cursor: win32::LoadCursorW(std::ptr::null_mut(), win32::IDC_ARROW as *const u16),
            hbr_background: std::ptr::null_mut(),
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: cls_name.as_ptr(),
            h_icon_sm: icon,
        };
        let _ = win32::RegisterClassExW(&wc);

        let title = win32::to_wide("Utterleaf · Settings");
        let work = win32::active_monitor_work_area();
        let w = 940.min(work.width() - 40).max(760);
        let h = 740.min(work.height() - 60).max(560);
        let x = work.left + (work.width() - w) / 2;
        let y = work.top + (work.height() - h) / 2;

        let hwnd = win32::CreateWindowExW(
            0,
            cls_name.as_ptr(),
            title.as_ptr(),
            win32::WS_OVERLAPPEDWINDOW | win32::WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            if !icon.is_null() {
                win32::DestroyIcon(icon);
            }
            return;
        }
        let dpi = win32::GetDpiForWindow(hwnd).max(96);
        let scaled_w = scale_px(940, dpi).min(work.width() - 40).max(scale_px(760, dpi).min(work.width() - 40));
        let scaled_h = scale_px(740, dpi).min(work.height() - 60).max(scale_px(560, dpi).min(work.height() - 60));
        let sx = work.left + (work.width() - scaled_w) / 2;
        let sy = work.top + (work.height() - scaled_h) / 2;
        win32::MoveWindow(hwnd, sx, sy, scaled_w, scaled_h, 0);
        win32::apply_dark_window_chrome(hwnd, win32::rgb(C_SIDEBAR.0, C_SIDEBAR.1, C_SIDEBAR.2));

        let mut state = Box::new(SettingsState::new(cfg, dpi, runtime_stats, on_saved));
        let edit_cls = win32::to_wide("EDIT");
        let make_edit = |id: usize, multiline: bool| -> HWND {
            let style = win32::WS_CHILD
                | win32::WS_TABSTOP
                | if multiline {
                    win32::ES_MULTILINE | win32::ES_AUTOVSCROLL | win32::ES_WANTRETURN | win32::WS_VSCROLL
                } else {
                    win32::ES_AUTOHSCROLL
                };
            let e = win32::CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                std::ptr::null(),
                style,
                0,
                0,
                10,
                10,
                hwnd,
                id as win32::HMENU,
                hinst,
                std::ptr::null_mut(),
            );
            win32::SendMessageW(e, win32::WM_SETFONT, state.fonts.body as usize, 1);
            win32::SendMessageW(e, win32::EM_SETMARGINS, win32::EC_LEFTMARGIN | win32::EC_RIGHTMARGIN, (6 << 16) | 6);
            e
        };
        state.edit_vocab = make_edit(ID_EDIT_VOCAB, true);
        state.edit_snippets = make_edit(ID_EDIT_SNIPPETS, true);
        state.edit_sample = make_edit(ID_EDIT_SAMPLE, false);
        set_edit_text(state.edit_vocab, &state.vocab_text);
        set_edit_text(state.edit_snippets, &state.snippets_text);
        set_edit_text(state.edit_sample, &state.sample_text);

        win32::SetWindowLongPtrW(hwnd, win32::GWLP_USERDATA, (&mut *state as *mut SettingsState) as isize);
        win32::ShowWindow(hwnd, win32::SW_SHOW);
        win32::UpdateWindow(hwnd);
        win32::SetForegroundWindow(hwnd);

        let mut msg = win32::MSG::default();
        while win32::GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            win32::TranslateMessage(&msg);
            win32::DispatchMessageW(&msg);
        }
        win32::SetWindowLongPtrW(hwnd, win32::GWLP_USERDATA, 0);
        if !icon.is_null() {
            win32::DestroyIcon(icon);
        }
    }
}

pub fn render_settings_screenshot(
    cfg: Config,
    page_name: &str,
    dpi: u32,
    sample_stats: Option<RuntimeStats>,
    path: &std::path::Path,
) -> std::io::Result<()> {
    let stats_arc = sample_stats.map(|s| Arc::new(Mutex::new(s)));
    let mut state = SettingsState::new(cfg, dpi.max(96), stats_arc, None);
    state.page = match page_name {
        "vocabulary" => Page::Vocabulary,
        "commands" => Page::Commands,
        "engine" | "privacy" => Page::SpeechPrivacy,
        _ => Page::Dictation,
    };
    let w = scale_px(940, state.dpi);
    let h = scale_px(740, state.dpi);
    state.render(w, h);
    state
        .backbuf
        .as_ref()
        .ok_or_else(|| std::io::Error::other("Backbuffer unavailable"))?
        .save_bmp(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpi_scaling_maps_100_150_200_accurately() {
        assert_eq!(scale_px(200, 96), 200);
        assert_eq!(scale_px(200, 144), 300);
        assert_eq!(scale_px(200, 192), 400);
        assert_eq!(scale_px(100, 72), 100); // floor at 96 DPI
    }
}
