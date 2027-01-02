//! Shared application orchestrator for both `utterleaf-rs` (windowless GUI) and `utterleaf-rs-cli` (console).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::audio::{self, Recorder, SAMPLE_RATE};
use crate::beep::{self, Cue};
use crate::config::{self, Config};
use crate::download;
use crate::hotkey::{HotkeyEvent, HotkeyMode, HotkeyWatcher};
use crate::inject::{self, LastDelivery};
use crate::ort::{self, ParakeetEngine, TranscribeResult};
use crate::pill::{self, PillController, PillKind};
use crate::polish::{CommandKind, PolishOptions, polish_local, prepare_delivery, replace_last_occurrence};
use crate::settings_ui;
use crate::streaming::{StreamCommitter, looks_like_command_start};
use crate::tray::{self, TrayAction, TrayController, TrayStatus, TrayView};
use crate::win32;

#[derive(Clone, Debug, Default)]
pub struct RuntimeStats {
    pub loaded_model: String,
    pub ort_version: String,
    pub last_decode_ms: u64,
    pub last_rtf: f32,
    pub session_takes: u32,
}

pub fn run_entry(args: &[String], is_cli: bool) -> i32 {
    let mut no_tray = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                print_help();
                return 0;
            }
            "--version" | "-V" => {
                println!("Utterleaf (Native Rust) v{}", env!("CARGO_PKG_VERSION"));
                return 0;
            }
            "--doctor" => {
                run_doctor();
                return 0;
            }
            "--toggle" => {
                if tray::send_ipc_command(tray::IPC_TOGGLE) {
                    if is_cli { println!("ok"); }
                    return 0;
                }
                eprintln!("Utterleaf (Rust) is not running.");
                return 1;
            }
            "--copy-last" => {
                if tray::send_ipc_command(tray::IPC_COPY_LAST) {
                    if is_cli { println!("ok"); }
                    return 0;
                }
                eprintln!("Utterleaf (Rust) is not running.");
                return 1;
            }
            "--forget-last" => {
                if tray::send_ipc_command(tray::IPC_FORGET_LAST) {
                    if is_cli { println!("ok"); }
                    return 0;
                }
                eprintln!("Utterleaf (Rust) is not running.");
                return 1;
            }
            "--quit" => {
                if tray::send_ipc_command(tray::IPC_QUIT) {
                    if is_cli { println!("ok"); }
                    return 0;
                }
                eprintln!("Utterleaf (Rust) is not running.");
                return 1;
            }
            "--settings" => {
                if tray::send_ipc_command(tray::IPC_SETTINGS) {
                    return 0;
                }
                let cfg = config::load_config();
                settings_ui::run_settings_window(cfg, None, None);
                return 0;
            }
            "--polish" => {
                let text = args.get(i + 1).map(String::as_str).unwrap_or("");
                let app = args.get(i + 2).map(String::as_str).unwrap_or("");
                let cfg = config::load_config();
                let vocab = config::parse_vocabulary(&config::load_vocabulary_text());
                let snippets = config::parse_snippets(&config::load_snippets_text());
                let opts = PolishOptions {
                    app_name: app,
                    vocab: &vocab,
                    snippets: &snippets,
                    text_cleanup: cfg.text_cleanup,
                    remove_fillers: cfg.remove_fillers,
                    fix_corrections: cfg.fix_corrections,
                    output_format: &cfg.output_format,
                };
                println!("{}", polish_local(text, &opts).text);
                return 0;
            }
            "--transcribe-wav" => {
                let Some(wav_path) = args.get(i + 1) else {
                    eprintln!("Usage: utterleaf-rs-cli --transcribe-wav <path.wav> [parakeet-v2|parakeet-v3]");
                    return 2;
                };
                let model_override = args.get(i + 2).map(String::as_str);
                return crate::file_transcription::run_transcribe_wav(&PathBuf::from(wav_path), model_override);
            }
            "--bench-wav" => {
                let Some(wav_path) = args.get(i + 1) else {
                    eprintln!("Usage: utterleaf-rs-cli --bench-wav <path.wav> [parakeet-v2|parakeet-v3] [trials]");
                    return 2;
                };
                let model = args.get(i + 2).map(String::as_str).unwrap_or("parakeet-v2");
                let trials = args.get(i + 3).and_then(|s| s.parse::<usize>().ok()).unwrap_or(5).clamp(1, 50);
                return run_bench_wav(&PathBuf::from(wav_path), model, trials);
            }
            "--download-model" => {
                let model = args.get(i + 1).map(String::as_str).unwrap_or("parakeet-v2");
                return run_download_cli(model);
            }
            "--screenshot-settings" => {
                let out = args.get(i + 1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("settings-preview.bmp"));
                let page = args.get(i + 2).map(String::as_str).unwrap_or("dictation");
                let dpi = args.get(i + 3).and_then(|s| s.parse::<u32>().ok()).unwrap_or(96);
                let cfg = config::load_config();
                let sample_stats = RuntimeStats {
                    loaded_model: cfg.model.clone(),
                    ort_version: "1.28.0".to_string(),
                    last_decode_ms: 482,
                    last_rtf: 11.6,
                    session_takes: 12,
                };
                match settings_ui::render_settings_screenshot(cfg, page, dpi, Some(sample_stats), &out) {
                    Ok(()) => {
                        println!("Wrote {}", out.display());
                        return 0;
                    }
                    Err(e) => {
                        eprintln!("Screenshot failed: {e}");
                        return 1;
                    }
                }
            }
            "--screenshot-pill" => {
                let out = args.get(i + 1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("pill-preview.bmp"));
                match pill::render_pill_showcase_bmp(&out) {
                    Ok(()) => {
                        println!("Wrote {}", out.display());
                        return 0;
                    }
                    Err(e) => {
                        eprintln!("Pill screenshot failed: {e}");
                        return 1;
                    }
                }
            }
            "--no-tray" => no_tray = true,
            other => {
                eprintln!("Unknown option: {other}\nRun with --help for usage.");
                return 2;
            }
        }
        i += 1;
    }

    run_desktop_app(no_tray);
    0
}

fn print_help() {
    println!(
        "Utterleaf (Native Rust) v{}\n\
         Zero-dependency local Windows dictation powered by Parakeet ONNX.\n\n\
         Usage: utterleaf-rs-cli [OPTIONS]\n\n\
         Options:\n\
           --settings                              Open or focus the native dark-glass Settings window\n\
           --toggle                                Toggle dictation on a running Utterleaf instance\n\
           --copy-last                             Copy the last dictation (2-minute memory slot)\n\
           --forget-last                           Clear the in-memory recovery slot immediately\n\
           --quit                                  Stop the running Utterleaf instance\n\
           --doctor                                Check microphones, local ONNX models, and runtime\n\
           --polish <TEXT> [APP]                   Run local polish + commands on stdout\n\
           --transcribe-wav <PATH> [MODEL]         Transcribe a 16-bit PCM WAV offline (parakeet-v2|parakeet-v3)\n\
           --download-model <parakeet-v2|v3>       Download pinned onnx-asr-v0.13 pack via WinHTTP\n\
           --screenshot-settings <BMP> [PAGE] [DPI] Render Settings GUI snapshot\n\
           --screenshot-pill <BMP>                 Render floating waveform pill showcase\n\
           --no-tray                               Run without registering a system tray icon\n\
           --version, -V                           Print version and exit\n\
           --help, -h                              Show this help message",
        env!("CARGO_PKG_VERSION")
    );
}

fn run_doctor() {
    let cfg = config::load_config();
    println!("Utterleaf Native Rust v{}", env!("CARGO_PKG_VERSION"));
    println!("  data_dir      : {}", config::data_dir().display());
    println!("  hotkey        : {} ({})", cfg.hotkey, cfg.mode);
    println!("  model         : {}", cfg.model);
    println!("  live_typing   : {}", cfg.live_typing);
    println!("  auto_stop     : {} ({:.1}s)", cfg.speech_end_enabled, cfg.speech_end_pause_ms as f32 / 1000.0);
    println!("  allow_network : {} (local-first)", cfg.allow_network);
    println!("  indicator     : {} (live_preview={})", cfg.indicator, cfg.live_preview);

    let mics = audio::list_input_devices();
    println!("  microphones   : {}", if mics.is_empty() { "none detected".to_string() } else { mics.join(", ") });

    match ort::find_onnxruntime_dll(&cfg.ort_path) {
        Some(p) => println!("  onnxruntime   : found ({})", p.display()),
        None => println!("  onnxruntime   : missing (place onnxruntime.dll beside exe or set ort_path)"),
    }
    for name in ["parakeet-v2", "parakeet-v3"] {
        let st = ort::inspect_model(name);
        if st.installed {
            let sz = download::format_bytes(download::model_size_bytes(name));
            println!("  model {:11}: installed ({sz}, {})", name, st.dir.display());
        } else if !st.compatible {
            println!("  model {:11}: incompatible schema (re-download onnx-asr-v0.13)", name);
        } else {
            println!("  model {:11}: missing ({})", name, st.missing.join(", "));
        }
    }
}

fn run_download_cli(model: &str) -> i32 {
    println!("Downloading {model} (@ {}) via WinHTTP…", download::ONNX_REVISION);
    let cancel = AtomicBool::new(false);
    match download::download_model_pack(model, &cancel, |p| {
        if p.bytes_total > 0 {
            let pct = (p.bytes_done as f64 * 100.0 / p.bytes_total as f64).min(100.0);
            println!(
                "  [{}/{}] {} — {} / {} ({:.0}%)",
                p.file_index,
                p.total_files,
                p.file_name,
                download::format_bytes(p.bytes_done),
                download::format_bytes(p.bytes_total),
                pct
            );
        } else {
            println!(
                "  [{}/{}] {} — {}",
                p.file_index,
                p.total_files,
                p.file_name,
                download::format_bytes(p.bytes_done)
            );
        }
    }) {
        Ok(()) => {
            println!("Installed {model} ({}).", download::format_bytes(download::model_size_bytes(model)));
            0
        }
        Err(e) => {
            eprintln!("Download failed: {e}");
            1
        }
    }
}

fn run_bench_wav(wav_path: &PathBuf, model: &str, trials: usize) -> i32 {
    let cfg = config::load_config();
    let audio = match audio::load_wav_16k(wav_path) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("Audio error: {e}");
            return 1;
        }
    };
    let t_load = Instant::now();
    let engine = match ParakeetEngine::load(model, &cfg.ort_path) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("Engine error: {e}");
            return 1;
        }
    };
    let load_ms = t_load.elapsed().as_millis();
    // Correctness oracle warm-up run (per measure-latency-contracts)
    let oracle = match engine.transcribe(&audio) {
        Ok(r) => r.text,
        Err(e) => {
            eprintln!("Warm-up transcription failed: {e}");
            return 1;
        }
    };
    let mut times_ms = Vec::with_capacity(trials);
    for trial in 0..trials {
        let t0 = Instant::now();
        match engine.transcribe(&audio) {
            Ok(r) => {
                if r.text != oracle {
                    eprintln!("Determinism oracle mismatch on trial {}: {:?} != {:?}", trial + 1, r.text, oracle);
                    return 1;
                }
                times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            Err(e) => {
                eprintln!("Trial {} failed: {e}", trial + 1);
                return 1;
            }
        }
    }
    times_ms.sort_by(|a, b| a.total_cmp(b));
    let audio_sec = audio.len() as f64 / SAMPLE_RATE as f64;
    let p50 = times_ms[times_ms.len() / 2];
    let p95_idx = ((times_ms.len() as f64 * 0.95).ceil() as usize).saturating_sub(1).min(times_ms.len() - 1);
    let p95 = times_ms[p95_idx];
    let rtf_p50 = if p50 > 0.0 { audio_sec / (p50 / 1000.0) } else { 0.0 };
    println!(
        "BENCH model={} ORT={} load={}ms audio={:.2}s n={} | min={:.1}ms p50={:.1}ms ({:.1}x RT) p95={:.1}ms max={:.1}ms | oracle=MATCH",
        model, engine.runtime_version(), load_ms, audio_sec, trials, times_ms[0], p50, rtf_p50, p95, times_ms[times_ms.len() - 1]
    );
    println!("TEXT: {oracle}");
    0
}

struct AppRuntime {
    cfg: Config,
    vocab: Vec<(String, String)>,
    snippets: HashMap<String, String>,
    engine: Option<Arc<Mutex<ParakeetEngine>>>,
    stats: Arc<Mutex<RuntimeStats>>,
    recorder: Recorder,
    last_delivery: Option<LastDelivery>,
    boundary: Option<Boundary>,
    /// Completion of the newest stopped take. It joins the one before it.
    finishing: Option<thread::JoinHandle<()>>,
    recording: bool,
    take_started: Instant,
    target_hwnd: usize,
    target_app: String,
    stream_cancel: Arc<AtomicBool>,
    stream_state: Arc<Mutex<LiveTakeState>>,
}

#[derive(Default)]
struct LiveTakeState {
    committer: Option<StreamCommitter>,
    /// Confirmed words waiting to be typed into the editor.
    untyped: Vec<String>,
    live_typed_chars: usize,
    live_typed_text: String,
    live_leading_space: bool,
    live_typing_paused: bool,
    live_typing_deferred_command: bool,
    used_stream: bool,
    fell_behind: bool,
}

fn run_desktop_app(no_tray: bool) {
    let mutex_name = win32::to_wide("Local\\UtterleafRustDesktopSingleInstanceV1");
    let mutex_handle = unsafe { win32::CreateMutexW(std::ptr::null(), 1, mutex_name.as_ptr()) };
    if unsafe { win32::GetLastError() } == win32::ERROR_ALREADY_EXISTS {
        // Focus settings on the already-running instance rather than silently dying
        let _ = tray::send_ipc_command(tray::IPC_SETTINGS);
        if !mutex_handle.is_null() {
            unsafe { win32::CloseHandle(mutex_handle); }
        }
        return;
    }

    let cfg = config::load_config();
    let vocab = config::parse_vocabulary(&config::load_vocabulary_text());
    let snippets = config::parse_snippets(&config::load_snippets_text());
    let stats = Arc::new(Mutex::new(RuntimeStats::default()));

    let pill = Arc::new(PillController::start(cfg.indicator));

    let (hk_tx, hk_rx) = mpsc::channel::<HotkeyEvent>();
    let watcher = match HotkeyWatcher::start(&cfg.hotkey, HotkeyMode::parse(&cfg.mode), hk_tx.clone()) {
        Ok(w) => Arc::new(w),
        Err(e) => {
            eprintln!("Fatal hotkey error: {e}");
            return;
        }
    };

    let (tray_tx, tray_rx) = mpsc::channel::<TrayAction>();
    let tray = if no_tray {
        None
    } else {
        Some(Arc::new(TrayController::start(
            TrayView {
                status: TrayStatus::Ready,
                tooltip: format!("Utterleaf (Rust) · Loading {}…", cfg.model),
                mode: cfg.mode.clone(),
                live_typing: cfg.live_typing,
                has_recovery: false,
            },
            tray_tx.clone(),
        )))
    };

    let runtime = Arc::new(Mutex::new(AppRuntime {
        recorder: Recorder::new(cfg.microphone.clone()),
        cfg: cfg.clone(),
        vocab,
        snippets,
        engine: None,
        stats: Arc::clone(&stats),
        last_delivery: None,
        boundary: None,
        finishing: None,
        recording: false,
        take_started: Instant::now(),
        target_hwnd: 0,
        target_app: String::new(),
        stream_cancel: Arc::new(AtomicBool::new(false)),
        stream_state: Arc::new(Mutex::new(LiveTakeState::default())),
    }));

    // Warm up Parakeet ONNX in background
    spawn_model_loader(
        Arc::clone(&runtime),
        tray.clone(),
        Some(Arc::clone(&pill)),
        cfg.model.clone(),
        cfg.ort_path.clone(),
    );

    let quit = Arc::new(AtomicBool::new(false));
    let settings_open = Arc::new(AtomicBool::new(false));

    enum AppEvent {
        Hotkey(HotkeyEvent),
        Tray(TrayAction),
        Reload(Config, String, String),
    }
    let (ev_tx, ev_rx) = mpsc::channel::<AppEvent>();
    {
        let tx = ev_tx.clone();
        thread::spawn(move || {
            while let Ok(ev) = hk_rx.recv() {
                if tx.send(AppEvent::Hotkey(ev)).is_err() {
                    break;
                }
            }
        });
    }
    {
        let tx = ev_tx.clone();
        thread::spawn(move || {
            while let Ok(act) = tray_rx.recv() {
                if tx.send(AppEvent::Tray(act)).is_err() {
                    break;
                }
            }
        });
    }

    while !quit.load(Ordering::Acquire) {
        let Ok(ev) = ev_rx.recv() else {
            break;
        };
        match ev {
            AppEvent::Hotkey(start @ (HotkeyEvent::Start | HotkeyEvent::StartFromTray(_))) => {
                let hwnd = match start {
                    HotkeyEvent::StartFromTray(target) => target as win32::HWND,
                    _ => win32::foreground_window(),
                };
                handle_start(&runtime, &pill, &tray, &watcher, &hk_tx, hwnd);
            }
            AppEvent::Hotkey(HotkeyEvent::Lock) => {
                let beep_on = runtime.lock().unwrap().cfg.beep;
                beep::play(Cue::Lock, beep_on);
                pill.show(PillKind::Locked, "");
                if let Some(t) = &tray {
                    t.update(|v| {
                        v.status = TrayStatus::Locked;
                        v.tooltip = "Utterleaf (Rust) · Locked (tap shortcut to stop)".to_string();
                    });
                }
            }
            AppEvent::Hotkey(HotkeyEvent::Cancel) => {
                handle_cancel(&runtime, &pill, &tray);
            }
            AppEvent::Hotkey(HotkeyEvent::Stop) => {
                handle_stop(&runtime, &pill, &tray);
            }
            AppEvent::Tray(TrayAction::ToggleDictation(target)) => {
                watcher.toggle_manual(target);
            }
            AppEvent::Tray(TrayAction::SetMode(m)) => {
                let mut rt = runtime.lock().unwrap();
                rt.cfg.mode = m.to_string();
                let _ = config::save_config(&rt.cfg);
                let _ = watcher.reconfigure(&rt.cfg.hotkey, HotkeyMode::parse(&rt.cfg.mode));
                if let Some(t) = &tray {
                    t.update(|v| v.mode = m.to_string());
                }
            }
            AppEvent::Tray(TrayAction::ToggleLiveTyping) => {
                let mut rt = runtime.lock().unwrap();
                rt.cfg.live_typing = !rt.cfg.live_typing;
                let lt = rt.cfg.live_typing;
                let _ = config::save_config(&rt.cfg);
                if let Some(t) = &tray {
                    t.update(|v| v.live_typing = lt);
                }
            }
            AppEvent::Tray(TrayAction::CopyLast) => {
                let text = runtime
                    .lock()
                    .unwrap()
                    .last_delivery
                    .as_ref()
                    .filter(|d| d.is_valid())
                    .map(|d| d.text.clone());
                if let Some(txt) = text {
                    let _ = inject::write_clipboard_text(&txt);
                    pill.flash(PillKind::Pasted, "Copied last dictation", Duration::from_millis(1400));
                }
            }
            AppEvent::Tray(TrayAction::ForgetLast) => {
                {
                    let mut rt = runtime.lock().unwrap();
                    rt.last_delivery = None;
                    rt.boundary = None;
                }
                if let Some(t) = &tray {
                    t.update(|v| v.has_recovery = false);
                }
            }
            AppEvent::Tray(TrayAction::OpenSettings) => {
                if !settings_open.swap(true, Ordering::AcqRel) {
                    let cur_cfg = runtime.lock().unwrap().cfg.clone();
                    let tx = ev_tx.clone();
                    let flag = Arc::clone(&settings_open);
                    let st_ref = Arc::clone(&stats);
                    thread::spawn(move || {
                        settings_ui::run_settings_window(
                            cur_cfg,
                            Some(st_ref),
                            Some(Box::new(move |new_cfg, vocab_s, snip_s| {
                                let _ = tx.send(AppEvent::Reload(
                                    new_cfg.clone(),
                                    vocab_s.to_string(),
                                    snip_s.to_string(),
                                ));
                            })),
                        );
                        flag.store(false, Ordering::Release);
                    });
                }
            }
            AppEvent::Tray(TrayAction::Quit) => {
                quit.store(true, Ordering::Release);
            }
            AppEvent::Reload(new_cfg, vocab_s, snip_s) => {
                let needs_reload = {
                    let mut rt = runtime.lock().unwrap();
                    let changed = rt.cfg.model != new_cfg.model
                        || rt.cfg.ort_path != new_cfg.ort_path
                        || rt.engine.is_none();
                    rt.cfg = new_cfg.clone();
                    rt.vocab = config::parse_vocabulary(&vocab_s);
                    rt.snippets = config::parse_snippets(&snip_s);
                    rt.recorder.set_device(new_cfg.microphone.clone());
                    changed
                };
                pill.set_enabled(new_cfg.indicator);
                let _ = watcher.reconfigure(&new_cfg.hotkey, HotkeyMode::parse(&new_cfg.mode));
                if let Some(t) = &tray {
                    t.update(|v| {
                        v.mode = new_cfg.mode.clone();
                        v.live_typing = new_cfg.live_typing;
                    });
                }
                if needs_reload {
                    spawn_model_loader(
                        Arc::clone(&runtime),
                        tray.clone(),
                        None,
                        new_cfg.model.clone(),
                        new_cfg.ort_path.clone(),
                    );
                }
            }
        }
    }

    drop(watcher);
    drop(tray);
    drop(pill);
    if !mutex_handle.is_null() {
        unsafe { win32::CloseHandle(mutex_handle); }
    }
}

fn spawn_model_loader(
    rt: Arc<Mutex<AppRuntime>>,
    tray: Option<Arc<TrayController>>,
    pill: Option<Arc<PillController>>,
    model: String,
    ort_path: String,
) {
    thread::spawn(move || match ParakeetEngine::load(&model, &ort_path) {
        Ok(eng) => {
            let ver = eng.runtime_version().to_string();
            let stats_arc = {
                let mut guard = rt.lock().unwrap();
                guard.engine = Some(Arc::new(Mutex::new(eng)));
                Arc::clone(&guard.stats)
            };
            {
                let mut st = stats_arc.lock().unwrap();
                st.loaded_model = model.clone();
                st.ort_version = ver.clone();
            }
            if let Some(t) = tray {
                t.update(|v| {
                    v.status = TrayStatus::Ready;
                    v.tooltip = format!("Utterleaf (Rust) · {model} ready (ORT {ver})");
                });
            }
        }
        Err(e) => {
            eprintln!("Model load error: {e}");
            if let Some(t) = tray {
                t.update(|v| {
                    v.status = TrayStatus::Error;
                    v.tooltip = "Utterleaf (Rust) · Open Settings to install model".to_string();
                });
            }
            if let Some(pl) = pill {
                pl.flash(PillKind::Error, "Model not installed · open Settings", Duration::from_secs(4));
            }
        }
    });
}

fn handle_start(
    runtime: &Arc<Mutex<AppRuntime>>,
    pill: &Arc<PillController>,
    tray: &Option<Arc<TrayController>>,
    watcher: &Arc<HotkeyWatcher>,
    hk_tx: &mpsc::Sender<HotkeyEvent>,
    hwnd: win32::HWND,
) {
    let app_name = win32::window_app_identity(hwnd);
    let (
        beep_on,
        live_preview,
        live_typing,
        speech_end_enabled,
        speech_end_pause_ms,
        engine_opt,
        cancel,
        stream_state,
        snippets,
    ) = {
        let mut rt = runtime.lock().unwrap();
        if rt.recording {
            return;
        }
        if let Err(e) = rt.recorder.start() {
            let beep_flag = rt.cfg.beep;
            drop(rt);
            beep::play(Cue::Error, beep_flag);
            pill.flash(PillKind::Error, &e, Duration::from_secs(3));
            watcher.notify_idle();
            return;
        }
        rt.recording = true;
        rt.take_started = Instant::now();
        rt.target_hwnd = hwnd as usize;
        rt.target_app = app_name;
        rt.stream_cancel = Arc::new(AtomicBool::new(false));
        rt.stream_state = Arc::new(Mutex::new(LiveTakeState {
            committer: Some(StreamCommitter::new()),
            ..Default::default()
        }));
        (
            rt.cfg.beep,
            rt.cfg.live_preview,
            rt.cfg.live_typing,
            rt.cfg.speech_end_enabled,
            rt.cfg.speech_end_pause_ms,
            rt.engine.clone(),
            Arc::clone(&rt.stream_cancel),
            Arc::clone(&rt.stream_state),
            rt.snippets.clone(),
        )
    };

    beep::play(Cue::Start, beep_on);
    pill.show(PillKind::Listening, "");
    if let Some(t) = tray {
        t.update(|v| {
            v.status = TrayStatus::Listening;
            v.tooltip = "Utterleaf (Rust) · Listening…".to_string();
        });
    }

    // 1. 50 Hz waveform bar feeder + optional silence-after-speech auto-stop detector
    {
        let rt = Arc::clone(runtime);
        let pl = Arc::clone(pill);
        let c = Arc::clone(&cancel);
        let stop_tx = hk_tx.clone();
        let hotkey = Arc::clone(watcher);
        thread::spawn(move || {
            let mut heard_speech = false;
            let mut last_voice = Instant::now();
            let pause_limit = Duration::from_millis(speech_end_pause_ms.clamp(500, 3000) as u64);
            while !c.load(Ordering::Acquire) {
                let (bars, rms) = {
                    let guard = rt.lock().unwrap();
                    if !guard.recording {
                        break;
                    }
                    guard.recorder.levels()
                };
                pl.update_bars(bars, None);
                if speech_end_enabled {
                    if rms > 0.015 {
                        heard_speech = true;
                        last_voice = Instant::now();
                    } else if heard_speech && last_voice.elapsed() >= pause_limit {
                        // Only a stop the hotkey did not ask for resets it.
                        // Resetting when a stop is handled would also erase a
                        // newer press still waiting in the queue.
                        hotkey.notify_idle();
                        let _ = stop_tx.send(HotkeyEvent::Stop);
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(20));
            }
        });
    }

    // 2. Background incremental streaming / live-typing worker
    if let Some(engine_arc) = engine_opt {
        let rt = Arc::clone(runtime);
        let pl = Arc::clone(pill);
        let c = Arc::clone(&cancel);
        let st = Arc::clone(&stream_state);
        let target_hwnd = hwnd as usize;
        thread::spawn(move || {
            let mut last_decode = Instant::now();
            // Lock order is runtime then take. Holding both keeps a stop or
            // cancel from landing between the check and the keystrokes.
            let type_pending = || {
                let mut rt = rt.lock().unwrap();
                if c.load(Ordering::Acquire) {
                    return;
                }
                type_confirmed(&mut rt, &mut st.lock().unwrap(), &snippets, |chunk| {
                    inject::type_text_live(chunk, target_hwnd)
                });
            };
            while !c.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(90));
                type_pending();
                if c.load(Ordering::Acquire) || last_decode.elapsed() < Duration::from_millis(260) {
                    continue;
                }
                let anchor = {
                    let s = st.lock().unwrap();
                    s.committer.as_ref().map(|cm| cm.decode_start_sample).unwrap_or(0)
                };
                let snap = {
                    let guard = rt.lock().unwrap();
                    if !guard.recording {
                        break;
                    }
                    guard.recorder.snapshot_from(anchor, 10.0)
                };
                if snap.fell_behind {
                    // Re-decode the complete take on release, but keep previewing
                    // the available window so a pause can't disable live typing.
                    st.lock().unwrap().fell_behind = true;
                }
                if snap.samples.len() < SAMPLE_RATE / 2 {
                    continue;
                }
                last_decode = Instant::now();
                let res = {
                    let Ok(eng) = engine_arc.try_lock() else {
                        continue;
                    };
                    eng.transcribe(&snap.samples)
                };
                let Ok(tr) = res else {
                    continue;
                };
                if c.load(Ordering::Acquire) || tr.words.is_empty() {
                    continue;
                }
                {
                    let mut s = st.lock().unwrap();
                    if c.load(Ordering::Acquire) {
                        break;
                    }
                    let LiveTakeState { committer, untyped, used_stream, .. } = &mut *s;
                    let Some(cm) = committer.as_mut() else {
                        continue;
                    };
                    let confirmed = cm.update(snap.start_sample, snap.start_sample + snap.samples.len(), &tr.words);
                    *used_stream = true;
                    if confirmed.is_empty() {
                        continue;
                    }
                    if live_preview {
                        let full = cm.committed_raw_text();
                        let tail: String = full
                            .chars()
                            .rev()
                            .take(42)
                            .collect::<String>()
                            .chars()
                            .rev()
                            .collect();
                        pl.update_bars([0.3; 9], Some(&tail));
                    }
                    if live_typing {
                        untyped.extend(confirmed);
                    }
                }
                type_pending();
            }
        });
    }
}

// Type confirmed words once earlier takes have finished. Editor writes then
// stay in take order, so a take's Backspaces only ever reach its own text.
fn type_confirmed(
    rt: &mut AppRuntime,
    st: &mut LiveTakeState,
    snippets: &HashMap<String, String>,
    send: impl FnOnce(&str) -> bool,
) {
    if st.untyped.is_empty()
        || st.live_typing_paused
        || st.live_typing_deferred_command
        || rt.finishing.as_ref().is_some_and(|take| !take.is_finished())
    {
        return;
    }
    let Some(cm) = st.committer.as_mut() else { return };
    let first_chunk = st.live_typed_chars == 0;
    if first_chunk && looks_like_command_start(&cm.committed_raw_text(), snippets) {
        st.live_typing_deferred_command = true;
        return;
    }
    let needs_space = if first_chunk {
        needs_delivery_space(rt.boundary.as_ref(), rt.target_hwnd)
    } else {
        !st.live_typed_text.ends_with([' ', '\n'])
    };
    let chunk = cm.format_live_chunk(&std::mem::take(&mut st.untyped), needs_space);
    if chunk.is_empty() {
        return;
    }
    // Even a failed send may have changed the text before the caret.
    if let Some(delivery) = rt.last_delivery.as_mut()
        && delivery.target_hwnd == rt.target_hwnd
    {
        delivery.char_len = 0;
    }
    if send(&chunk) {
        if first_chunk {
            st.live_leading_space = needs_space;
        }
        // Estimate one Backspace per scalar. Editor behavior varies.
        st.live_typed_chars += chunk.chars().count();
        st.live_typed_text.push_str(&chunk);
        note_write(rt, rt.target_hwnd, !chunk.ends_with([' ', '\n']));
    } else {
        st.live_typing_paused = true;
    }
}

fn handle_cancel(
    runtime: &Arc<Mutex<AppRuntime>>,
    pill: &Arc<PillController>,
    tray: &Option<Arc<TrayController>>,
) {
    let cancelled = cancel_recording(&mut runtime.lock().unwrap());
    let Some(beep_on) = cancelled else {
        return;
    };
    beep::play(Cue::Stop, beep_on);
    pill.hide();
    if let Some(t) = tray {
        t.update(|v| {
            v.status = TrayStatus::Ready;
            v.tooltip = "Utterleaf (Rust) · Ready".to_string();
        });
    }
}

// Stop the recorder and streaming worker before returning the cancel cue.
fn cancel_recording(rt: &mut AppRuntime) -> Option<bool> {
    if !rt.recording {
        return None;
    }
    rt.recording = false;
    rt.stream_cancel.store(true, Ordering::Release);
    rt.recorder.abort();
    Some(rt.cfg.beep)
}

/// Silence appended for the release decode. A take that ends mid-speech often
/// loses its last word without it: in replay, 25 of 172 release points lost a
/// finished word, and 17 with half a second of padding.
const FINAL_PADDING: usize = SAMPLE_RATE / 2;

// Retry a failed streaming-tail decode against the complete take.
fn decode_final_text(
    st: &LiveTakeState,
    audio: &[f32],
    mut decode: impl FnMut(&[f32]) -> Result<TranscribeResult, String>,
) -> Result<String, String> {
    let mut decode = |samples: &[f32]| {
        let mut padded = samples.to_vec();
        padded.resize(samples.len() + FINAL_PADDING, 0.0);
        decode(&padded)
    };
    if st.used_stream
        && !st.fell_behind
        && let Some(cm) = st.committer.as_ref()
        && cm.committed_count > 0
        && cm.decode_start_sample < audio.len()
        && audio.len() - cm.decode_start_sample <= SAMPLE_RATE * 14
        && let Ok(tail) = decode(&audio[cm.decode_start_sample..])
    {
        return Ok(cm.combine_final_raw(cm.decode_start_sample, &tail.words));
    }
    Ok(decode(audio)?.text)
}

/// What Utterleaf last left before the caret, for spacing the next take.
#[derive(Clone, Copy)]
struct Boundary {
    target_hwnd: usize,
    at: Instant,
    needs_space: bool,
}

fn note_write(rt: &mut AppRuntime, target_hwnd: usize, needs_space: bool) {
    rt.boundary = Some(Boundary { target_hwnd, at: Instant::now(), needs_space });
}

fn needs_delivery_space(boundary: Option<&Boundary>, target_hwnd: usize) -> bool {
    boundary.is_some_and(|b| {
        b.target_hwnd == target_hwnd && b.at.elapsed() <= Duration::from_secs(120) && b.needs_space
    })
}

// A voice command may edit only an unexpired delivery that is still at the caret.
fn editable_delivery(current: Option<&LastDelivery>, target_hwnd: usize) -> Option<&LastDelivery> {
    current.filter(|d| {
        target_hwnd != 0 && d.target_hwnd == target_hwnd && d.char_len > 0 && d.is_valid()
    })
}

// Apply a scratch command to this take's live text, else to the prior delivery.
fn discard_take(
    rt: &mut AppRuntime,
    live_typed_chars: usize,
    live_leading_space: bool,
    target_hwnd: usize,
    backspace: impl FnOnce(usize, usize) -> bool,
) -> bool {
    let (chars, space_after) = if live_typed_chars > 0 {
        (live_typed_chars, live_leading_space)
    } else {
        let Some(prev) = editable_delivery(rt.last_delivery.as_ref(), target_hwnd) else {
            return false;
        };
        (prev.char_len, prev.space_before)
    };
    let scratched = backspace(chars, target_hwnd);
    if scratched {
        note_write(rt, target_hwnd, space_after);
        if live_typed_chars == 0 {
            rt.last_delivery = None;
        }
    } else if live_typed_chars == 0
        && let Some(delivery) = rt.last_delivery.as_mut()
    {
        // An incomplete backspace batch can leave the original text altered.
        delivery.char_len = 0;
    }
    scratched
}

// A replacement attempt does not retry input after an uncertain result.
fn replace_delivery(
    last_delivery: &mut Option<LastDelivery>,
    text: String,
    target_hwnd: usize,
    space_before: bool,
    delete: impl FnOnce() -> bool,
    paste: impl FnOnce(&str) -> bool,
) -> bool {
    let delivered = delete() && paste(&text);
    *last_delivery = Some(LastDelivery {
        char_len: if delivered { text.chars().count() } else { 0 },
        text,
        target_hwnd: if delivered { target_hwnd } else { 0 },
        space_before,
        delivered_at: Instant::now(),
    });
    delivered
}

fn handle_stop(
    runtime: &Arc<Mutex<AppRuntime>>,
    pill: &Arc<PillController>,
    tray: &Option<Arc<TrayController>>,
) {
    let (
        audio,
        cfg,
        vocab,
        snippets,
        engine_opt,
        stats_arc,
        target_hwnd,
        target_app,
        stream_state,
        elapsed,
    ) = {
        let mut rt = runtime.lock().unwrap();
        if !rt.recording {
            return;
        }
        rt.recording = false;
        rt.stream_cancel.store(true, Ordering::Release);
        // Measured before the release tail, so a stray tap is still ignored.
        let elapsed = rt.take_started.elapsed();
        let audio = rt.recorder.stop();
        (
            audio,
            rt.cfg.clone(),
            rt.vocab.clone(),
            rt.snippets.clone(),
            rt.engine.clone(),
            Arc::clone(&rt.stats),
            rt.target_hwnd,
            rt.target_app.clone(),
            Arc::clone(&rt.stream_state),
            elapsed,
        )
    };

    beep::play(Cue::Stop, cfg.beep);

    if audio.len() < SAMPLE_RATE / 8 || elapsed < Duration::from_millis(120) {
        pill.hide();
        if let Some(t) = tray {
            t.update(|v| {
                v.status = TrayStatus::Ready;
                v.tooltip = "Utterleaf (Rust) · Ready".to_string();
            });
        }
        return;
    }

    let Some(engine_arc) = engine_opt else {
        pill.flash(PillKind::Error, "Speech model still loading…", Duration::from_secs(2));
        return;
    };

    pill.show(PillKind::Processing, "");
    if let Some(t) = tray {
        t.update(|v| {
            v.status = TrayStatus::Processing;
            v.tooltip = "Utterleaf (Rust) · Transcribing…".to_string();
        });
    }

    let rt_ref = Arc::clone(runtime);
    let pl = Arc::clone(pill);
    let tr = tray.clone();

    finish_in_order(runtime, move || {
        // A newer take owns the pill; a late result must not replace it.
        let report = |kind, message, duration| {
            if !superseded(&rt_ref.lock().unwrap()) {
                pl.flash(kind, message, duration);
            }
        };
        let decode_t0 = Instant::now();
        let (decoded, live_typed_chars, live_typed_text, live_leading_space, paused) = {
            let st = stream_state.lock().unwrap();
            let decoded = decode_final_text(&st, &audio, |samples| {
                let eng = engine_arc.lock().map_err(|_| "Speech engine unavailable")?;
                eng.transcribe(samples)
            });
            (decoded, st.live_typed_chars, st.live_typed_text.clone(), st.live_leading_space, st.live_typing_paused)
        };
        let Ok(raw_text) = decoded else {
            beep::play(Cue::Error, cfg.beep);
            report(PillKind::Error, "Couldn't transcribe dictation", Duration::from_secs(2));
            finish_tray(&tr, &rt_ref);
            return;
        };
        let dec_ms = decode_t0.elapsed().as_millis() as u64;
        let audio_sec = audio.len() as f32 / SAMPLE_RATE as f32;
        {
            let mut s = stats_arc.lock().unwrap();
            s.last_decode_ms = dec_ms;
            s.last_rtf = if dec_ms > 0 { audio_sec / (dec_ms as f32 / 1000.0) } else { 0.0 };
            s.session_takes = s.session_takes.saturating_add(1);
        }

        let opts = PolishOptions {
            app_name: &target_app,
            vocab: &vocab,
            snippets: &snippets,
            text_cleanup: cfg.text_cleanup,
            remove_fillers: cfg.remove_fillers,
            fix_corrections: cfg.fix_corrections,
            output_format: &cfg.output_format,
        };
        let polished = polish_local(&raw_text, &opts);

        // A partial batch leaves the caret uncertain. Offer manual recovery
        // without creating an editable receipt or writing to another window.
        let recover = |text: &str| {
            rt_ref.lock().unwrap().last_delivery = (!text.is_empty()).then(|| LastDelivery {
                text: text.to_owned(),
                target_hwnd: 0,
                char_len: 0,
                space_before: false,
                delivered_at: Instant::now(),
            });
            beep::play(Cue::Error, cfg.beep);
            let message = if text.is_empty() { "Check typed text" } else { "Use Copy last dictation" };
            report(PillKind::Error, message, Duration::from_secs(2));
            finish_tray(&tr, &rt_ref);
        };
        if paused {
            recover(&polished.text);
            return;
        }

        let mut rt = rt_ref.lock().unwrap();
        let previous = editable_delivery(rt.last_delivery.as_ref(), target_hwnd);
        let previous_space = previous.is_some_and(|d| d.space_before);
        let replacement = match &polished.command {
            CommandKind::Discard if polished.discarded => {
                let scratched = discard_take(
                    &mut rt,
                    live_typed_chars,
                    live_leading_space,
                    target_hwnd,
                    inject::send_backspaces,
                );
                drop(rt);
                if scratched {
                    report(PillKind::Pasted, "Scratched", Duration::from_millis(900));
                } else {
                    report(PillKind::Error, "Couldn't scratch dictation", Duration::from_millis(900));
                }
                finish_tray(&tr, &rt_ref);
                return;
            }
            CommandKind::ReplaceLast => previous.map(|prev| {
                let space = prev.text.starts_with(' ');
                let text = prepare_delivery(&polished.text, &CommandKind::None, space);
                (prev.char_len, text, "Replaced")
            }),
            CommandKind::CorrectLast { target, replacement } => {
                let Some((prev, updated)) = previous.and_then(|prev| {
                    replace_last_occurrence(&prev.text, target, replacement).map(|updated| (prev, updated))
                }) else {
                    drop(rt);
                    report(PillKind::Error, "Couldn't apply correction", Duration::from_millis(1800));
                    finish_tray(&tr, &rt_ref);
                    return;
                };
                Some((prev.char_len, updated, "Corrected"))
            }
            _ => None,
        };
        if let Some((chars, text, message)) = replacement {
            let space_before = previous_space;
            let mut deleted = false;
            let delivered = replace_delivery(
                &mut rt.last_delivery,
                text,
                target_hwnd,
                space_before,
                || {
                    deleted = inject::send_backspaces(chars, target_hwnd);
                    deleted
                },
                |text| inject::paste_text(text, cfg.restore_clipboard, target_hwnd),
            );
            if delivered {
                let needs_space = rt.last_delivery.as_ref().is_some_and(|d| !d.text.ends_with([' ', '\n']));
                note_write(&mut rt, target_hwnd, needs_space);
            } else if deleted {
                note_write(&mut rt, target_hwnd, space_before);
            }
            drop(rt);
            if delivered {
                beep::play(Cue::Ok, cfg.beep);
                report(PillKind::Pasted, message, Duration::from_millis(900));
            } else {
                beep::play(Cue::Error, cfg.beep);
                report(PillKind::Error, "Use Copy last dictation", Duration::from_secs(2));
            }
            finish_tray(&tr, &rt_ref);
            return;
        }

        if polished.text.is_empty() {
            let newer = superseded(&rt);
            drop(rt);
            if !newer {
                pl.hide();
            }
            finish_tray(&tr, &rt_ref);
            return;
        }

        let space_before = if live_typed_chars > 0 {
            live_leading_space
        } else {
            needs_delivery_space(rt.boundary.as_ref(), target_hwnd)
        };
        let delivered = if live_typed_chars > 0 {
            let final_text = prepare_delivery(&polished.text, &polished.command, live_leading_space);
            if !inject::reconcile_live(&live_typed_text, &final_text, target_hwnd) {
                drop(rt);
                recover(&final_text);
                return;
            }
            final_text
        } else {
            let out = prepare_delivery(&polished.text, &polished.command, space_before);
            let ok = inject::paste_text(&out, cfg.restore_clipboard, target_hwnd);
            if !ok {
                drop(rt);
                recover(&out);
                return;
            }
            out
        };

        note_write(&mut rt, target_hwnd, !delivered.ends_with([' ', '\n']));
        rt.last_delivery = Some(LastDelivery {
            char_len: delivered.chars().count(),
            text: delivered,
            target_hwnd,
            space_before,
            delivered_at: Instant::now(),
        });
        drop(rt);
        beep::play(Cue::Ok, cfg.beep);
        report(PillKind::Pasted, "", Duration::from_millis(650));
        finish_tray(&tr, &rt_ref);
    });
}

// Run a stopped take's completion after every earlier one. Only the event loop
// calls this and starts takes, so none can begin while the chain is extended.
fn finish_in_order(runtime: &Arc<Mutex<AppRuntime>>, finish: impl FnOnce() + Send + 'static) {
    let earlier = runtime.lock().unwrap().finishing.take();
    let take = thread::spawn(move || {
        if let Some(earlier) = earlier {
            let _ = earlier.join();
        }
        finish();
    });
    runtime.lock().unwrap().finishing = Some(take);
}

// Called from a completion: a newer take is recording or still waiting.
fn superseded(rt: &AppRuntime) -> bool {
    rt.recording
        || rt.finishing.as_ref().is_some_and(|take| take.thread().id() != thread::current().id())
}

fn finish_tray(tray: &Option<Arc<TrayController>>, runtime: &Arc<Mutex<AppRuntime>>) {
    let (has_rec, newer) = {
        let rt = runtime.lock().unwrap();
        (rt.last_delivery.as_ref().is_some_and(LastDelivery::is_valid), superseded(&rt))
    };
    if let Some(t) = tray {
        t.update(|v| {
            if !newer {
                v.status = TrayStatus::Ready;
                v.tooltip = "Utterleaf (Rust) · Ready".to_string();
            }
            v.has_recovery = has_rec;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ort::TimedWord;

    fn previous_delivery() -> LastDelivery {
        LastDelivery {
            text: "Previous take.".into(),
            target_hwnd: 42,
            char_len: 14,
            space_before: false,
            delivered_at: Instant::now(),
        }
    }

    fn recording_runtime() -> AppRuntime {
        AppRuntime {
            cfg: Config::default(),
            vocab: Vec::new(),
            snippets: HashMap::new(),
            engine: None,
            stats: Arc::default(),
            recorder: Recorder::new(String::new()),
            last_delivery: Some(previous_delivery()),
            boundary: Some(Boundary { target_hwnd: 42, at: Instant::now(), needs_space: true }),
            finishing: None,
            recording: true,
            take_started: Instant::now(),
            target_hwnd: 42,
            target_app: String::new(),
            stream_cancel: Arc::default(),
            stream_state: Arc::default(),
        }
    }

    fn take_with(words: &[&str]) -> LiveTakeState {
        LiveTakeState {
            committer: Some(StreamCommitter::new()),
            untyped: words.iter().map(|w| w.to_string()).collect(),
            ..Default::default()
        }
    }

    fn type_into(rt: &mut AppRuntime, st: &mut LiveTakeState, editor: &mut String) {
        type_confirmed(rt, st, &HashMap::new(), |chunk| {
            editor.push_str(chunk);
            true
        });
    }

    #[test]
    fn failed_replacement_keeps_revised_text_copy_only() {
        for deleted in [false, true] {
            let mut receipt = Some(previous_delivery());
            assert!(!replace_delivery(
                &mut receipt,
                "Revised text.".into(),
                42,
                false,
                || deleted,
                |text| {
                    assert!(deleted, "never paste after a failed delete");
                    assert_eq!(text, "Revised text.");
                    false
                },
            ));
            let receipt = receipt.unwrap();
            assert_eq!(receipt.text, "Revised text.");
            assert_eq!(receipt.char_len, 0);
            assert_eq!(receipt.target_hwnd, 0);
            assert!(receipt.is_valid());
        }

        let mut receipt = Some(previous_delivery());
        assert!(replace_delivery(
            &mut receipt,
            "Revised text.".into(),
            42,
            false,
            || true,
            |_| true,
        ));
        let receipt = receipt.unwrap();
        assert_eq!(receipt.char_len, 13);
        assert_eq!(receipt.target_hwnd, 42);
    }

    #[test]
    fn newer_take_waits_for_the_older_one_before_typing() {
        let mut rt = recording_runtime();
        let mut editor = previous_delivery().text;
        let (finish, finished) = mpsc::channel::<()>();
        rt.finishing = Some(thread::spawn(move || {
            let _ = finished.recv();
        }));
        let mut newer = take_with(&["newer"]);
        type_into(&mut rt, &mut newer, &mut editor);
        assert_eq!(editor, "Previous take.");
        assert!(editable_delivery(rt.last_delivery.as_ref(), 42).is_some());

        // The older take's scratch still finds only its own text at the caret.
        assert!(discard_take(&mut rt, 0, false, 42, |chars, _| {
            editor.truncate(editor.len() - chars);
            true
        }));
        assert_eq!(editor, "");

        finish.send(()).unwrap();
        while !rt.finishing.as_ref().unwrap().is_finished() {
            thread::yield_now();
        }
        newer.untyped.push("words".into());
        type_into(&mut rt, &mut newer, &mut editor);
        assert_eq!(editor, "Newer words");
        assert!(newer.untyped.is_empty());
    }

    #[test]
    fn later_completion_runs_only_after_the_earlier_one() {
        let rt = Arc::new(Mutex::new(recording_runtime()));
        let (release, held) = mpsc::channel::<()>();
        let (ran, order) = mpsc::channel::<u8>();
        let first = ran.clone();
        finish_in_order(&rt, move || {
            let _ = held.recv();
            first.send(1).unwrap();
        });
        finish_in_order(&rt, move || ran.send(2).unwrap());
        // Bounded wait for something that must not happen.
        assert!(order.recv_timeout(Duration::from_millis(100)).is_err());
        release.send(()).unwrap();
        assert_eq!(order.iter().take(2).collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn live_chunks_keep_space_and_retire_the_prior_receipt() {
        let mut rt = recording_runtime();
        let mut st = take_with(&["second"]);
        let mut editor = previous_delivery().text;
        type_into(&mut rt, &mut st, &mut editor);
        st.untyped.push("take".into());
        type_into(&mut rt, &mut st, &mut editor);
        assert_eq!(editor, "Previous take. Second take");
        assert_eq!(st.live_typed_chars, " Second take".len());
        assert!(st.live_leading_space);
        assert!(editable_delivery(rt.last_delivery.as_ref(), 42).is_none());
        assert_eq!(rt.last_delivery.as_ref().unwrap().text, "Previous take.");

        // Another window neither inherits the space nor retires the receipt.
        let mut rt = recording_runtime();
        rt.target_hwnd = 24;
        let mut other = String::new();
        type_into(&mut rt, &mut take_with(&["second"]), &mut other);
        assert_eq!(other, "Second");
        assert!(editable_delivery(rt.last_delivery.as_ref(), 42).is_some());
    }

    #[test]
    fn failed_live_send_pauses_and_retires_the_prior_receipt() {
        let mut rt = recording_runtime();
        let mut st = take_with(&["second"]);
        type_confirmed(&mut rt, &mut st, &HashMap::new(), |_| false);
        assert!(st.live_typing_paused);
        assert!(editable_delivery(rt.last_delivery.as_ref(), 42).is_none());
        assert!(needs_delivery_space(rt.boundary.as_ref(), 42));
    }

    #[test]
    fn spoken_command_is_not_typed() {
        let mut rt = recording_runtime();
        let mut st = take_with(&[]);
        let cm = st.committer.as_mut().unwrap();
        let words = [
            TimedWord { word: "scratch".into(), start: 0.0, end: 0.4 },
            TimedWord { word: "that".into(), start: 0.5, end: 0.8 },
            TimedWord { word: "now".into(), start: 0.9, end: 1.2 },
        ];
        cm.update(0, 2 * SAMPLE_RATE, &words);
        st.untyped = cm.update(0, 2 * SAMPLE_RATE, &words);
        type_confirmed(&mut rt, &mut st, &HashMap::new(), |_| panic!("typed a command"));
        assert!(editable_delivery(rt.last_delivery.as_ref(), 42).is_some());
    }

    #[test]
    fn scratching_restores_the_spacing_before_the_removed_text() {
        // This take's live text: the space it added goes back to being needed.
        let mut rt = recording_runtime();
        rt.boundary = None;
        assert!(discard_take(&mut rt, 12, true, 42, |chars, hwnd| {
            assert_eq!((chars, hwnd), (12, 42));
            true
        }));
        assert!(needs_delivery_space(rt.boundary.as_ref(), 42));

        // A newline delivery added no space, but the text before it still wants one.
        let mut rt = recording_runtime();
        rt.boundary = None;
        rt.last_delivery = Some(LastDelivery {
            text: "\n".into(),
            char_len: 1,
            space_before: true,
            ..previous_delivery()
        });
        assert!(discard_take(&mut rt, 0, false, 42, |chars, _| chars == 1));
        assert!(needs_delivery_space(rt.boundary.as_ref(), 42));

        // A first delivery leaves none to add, and can be scratched only once.
        let mut rt = recording_runtime();
        assert!(discard_take(&mut rt, 0, false, 42, |chars, _| chars == 14));
        assert!(!needs_delivery_space(rt.boundary.as_ref(), 42));
        assert!(!discard_take(&mut rt, 0, false, 42, |_, _| panic!("already discarded")));
    }

    #[test]
    fn failed_backspace_keeps_spacing_and_is_not_retried() {
        let mut rt = recording_runtime();
        assert!(!discard_take(&mut rt, 0, false, 42, |_, _| false));
        assert!(needs_delivery_space(rt.boundary.as_ref(), 42));
        assert!(editable_delivery(rt.last_delivery.as_ref(), 42).is_none());
        assert!(!discard_take(&mut rt, 0, false, 42, |_, _| panic!("retried")));
    }

    #[test]
    fn failed_tail_retries_full_take_and_later_take_can_decode() {
        let mut committer = StreamCommitter::new();
        let words = [
            TimedWord { word: "Hello.".into(), start: 0.5, end: 1.0 },
            TimedWord { word: "again".into(), start: 1.1, end: 1.5 },
        ];
        committer.update(0, 2 * SAMPLE_RATE, &words);
        committer.update(0, 2 * SAMPLE_RATE, &words);
        let tail_start = committer.decode_start_sample;
        assert!(tail_start > 0);
        let st = LiveTakeState {
            committer: Some(committer),
            used_stream: true,
            ..Default::default()
        };
        let audio = vec![0.0; 2 * SAMPLE_RATE];
        let tail = decode_final_text(&st, &audio, |samples| {
            assert_eq!(samples.len(), audio.len() - tail_start + FINAL_PADDING);
            Ok(TranscribeResult::default())
        });
        assert_eq!(tail.unwrap(), "Hello.");

        let mut attempts = Vec::new();
        let error = decode_final_text(&st, &audio, |samples| {
            attempts.push(samples.len());
            Err("injected decoder error".into())
        });
        let tried = [audio.len() - tail_start + FINAL_PADDING, audio.len() + FINAL_PADDING];
        assert_eq!(attempts, tried);
        assert_eq!(error.unwrap_err(), "injected decoder error");

        let mut attempts = Vec::new();
        let recovered = decode_final_text(&st, &audio, |samples| {
            attempts.push(samples.len());
            if attempts.len() == 1 {
                return Err("injected tail error".into());
            }
            Ok(TranscribeResult { text: "Full take.".into(), words: Vec::new() })
        });
        let tried = [audio.len() - tail_start + FINAL_PADDING, audio.len() + FINAL_PADDING];
        assert_eq!(attempts, tried);
        assert_eq!(recovered.unwrap(), "Full take.");

        let recovered = decode_final_text(&LiveTakeState::default(), &audio, |_| {
            Ok(TranscribeResult { text: "Next take.".into(), words: Vec::new() })
        });
        assert_eq!(recovered.unwrap(), "Next take.");
    }

    #[test]
    fn successful_silence_returns_empty_text() {
        let audio = vec![0.0; SAMPLE_RATE];
        let quiet = decode_final_text(&LiveTakeState::default(), &audio, |_| {
            Ok(TranscribeResult::default())
        });
        assert_eq!(quiet.unwrap(), "");
    }

    // Replay a recording through the live path and compare with one full decode.
    // UTTERLEAF_REPLAY_WAV="a.wav;b.wav" cargo test --release --lib replay -- --ignored --nocapture
    // UTTERLEAF_REPLAY_ORT names onnxruntime.dll when the test binary cannot find it.
    #[test]
    #[ignore = "needs an installed model and UTTERLEAF_REPLAY_WAV"]
    fn replay_recordings_through_live_typing() {
        let paths = std::env::var("UTTERLEAF_REPLAY_WAV").expect("set UTTERLEAF_REPLAY_WAV");
        let model = std::env::var("UTTERLEAF_REPLAY_MODEL").unwrap_or_else(|_| "parakeet-v3".into());
        let ort_path = std::env::var("UTTERLEAF_REPLAY_ORT").unwrap_or_else(|_| config::load_config().ort_path);
        let engine = ParakeetEngine::load(&model, &ort_path).unwrap();
        let words = |text: &str| -> Vec<String> {
            text.split_whitespace()
                .map(|w| w.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase())
                .filter(|w| !w.is_empty())
                .collect()
        };
        for path in paths.split(';') {
            let audio = audio::load_wav_16k(&PathBuf::from(path)).unwrap();
            let full = engine.transcribe(&audio).unwrap().text;
            let mut rt = recording_runtime();
            rt.boundary = None;
            let reference = engine.transcribe(&audio).unwrap().words;
            let (mut lost, mut cuts) = (0usize, 0usize);
            let mut st = take_with(&[]);
            let (mut editor, mut first_word_sec, mut behind) = (String::new(), None, 0);
            let step = SAMPLE_RATE * 35 / 100;
            for end in (step..audio.len()).step_by(step) {
                let anchor = st.committer.as_ref().unwrap().decode_start_sample;
                let start = anchor.max(end.saturating_sub(10 * SAMPLE_RATE));
                if start > anchor {
                    st.fell_behind = true;
                    behind += 1;
                }
                if end - start < SAMPLE_RATE / 2 {
                    continue;
                }
                let tr = engine.transcribe(&audio[start..end]).unwrap();
                if tr.words.is_empty() {
                    continue;
                }
                let confirmed = st.committer.as_mut().unwrap().update(start, end, &tr.words);
                st.used_stream = true;
                st.untyped.extend(confirmed);
                type_into(&mut rt, &mut st, &mut editor);
                // Release here: which of the last words already spoken are missing?
                if std::env::var_os("UTTERLEAF_REPLAY_CUTS").is_some() {
                    let spoken: Vec<String> = reference
                        .iter()
                        .filter(|w| w.end + 0.1 <= end as f32 / SAMPLE_RATE as f32)
                        .flat_map(|w| words(&w.word))
                        .collect();
                    let text = decode_final_text(&st, &audio[..end], |x| engine.transcribe(x));
                    let got = words(&text.unwrap());
                    let near = &got[got.len().saturating_sub(7)..];
                    let last = &spoken[spoken.len().saturating_sub(3)..];
                    lost += last.iter().filter(|w| !near.contains(w)).count();
                    cuts += 1;
                }
                if first_word_sec.is_none() && !editor.is_empty() {
                    first_word_sec = Some(end as f32 / SAMPLE_RATE as f32);
                }
            }
            let t0 = Instant::now();
            let last = decode_final_text(&st, &audio, |samples| engine.transcribe(samples)).unwrap();
            let release_ms = t0.elapsed().as_millis();
            let shared = editor.chars().zip(last.chars()).take_while(|(a, b)| a == b).count();
            println!(
                "\n== {path}\n{:.1}s audio | first live text {first_word_sec:?}s | release decode {release_ms}ms | skipped windows {behind}\n\
                 words: full {} final {} | release rewrites {} of {} typed chars",
                audio.len() as f32 / SAMPLE_RATE as f32,
                words(&full).len(),
                words(&last).len(),
                editor.chars().count() - shared,
                editor.chars().count(),
            );
            if cuts > 0 {
                println!("released at {cuts} points: {lost} finished words missing");
            }
            println!("LIVE : {editor}");
            if words(&full) != words(&last) || editor.chars().count() != shared {
                println!("RELEASE: {last}");
            }
            if words(&full) != words(&last) {
                println!("FULL : {full}\nFINAL: {last}");
            }
        }
    }
}
