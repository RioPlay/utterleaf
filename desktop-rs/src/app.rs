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
use crate::ort::{self, ParakeetEngine};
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
                return run_transcribe_wav(&PathBuf::from(wav_path), model_override);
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

fn run_transcribe_wav(wav_path: &PathBuf, model_override: Option<&str>) -> i32 {
    let cfg = config::load_config();
    let model = model_override.unwrap_or(&cfg.model);
    let t0 = Instant::now();
    let audio = match audio::load_wav_16k(wav_path) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("Audio error: {e}");
            return 1;
        }
    };
    let engine = match ParakeetEngine::load(model, &cfg.ort_path) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("Engine error: {e}");
            return 1;
        }
    };
    let load_ms = t0.elapsed().as_millis();
    // Run a quick warm pass + timed pass? Single pass reports cold-after-load latency truthfully!
    let t1 = Instant::now();
    match engine.transcribe(&audio) {
        Ok(res) => {
            let dec_ms = t1.elapsed().as_millis();
            let audio_sec = audio.len() as f32 / SAMPLE_RATE as f32;
            let rtf = if dec_ms > 0 { audio_sec / (dec_ms as f32 / 1000.0) } else { 0.0 };
            let vocab = config::parse_vocabulary(&config::load_vocabulary_text());
            let snippets = config::parse_snippets(&config::load_snippets_text());
            let opts = PolishOptions {
                vocab: &vocab,
                snippets: &snippets,
                text_cleanup: cfg.text_cleanup,
                remove_fillers: cfg.remove_fillers,
                fix_corrections: cfg.fix_corrections,
                output_format: &cfg.output_format,
                ..Default::default()
            };
            let polished = polish_local(&res.text, &opts);
            println!(
                "ORT v{} | model={} | load={}ms | audio={:.2}s | decode={}ms ({:.1}x RT)",
                engine.runtime_version(),
                engine.model_name,
                load_ms,
                audio_sec,
                dec_ms,
                rtf
            );
            println!("RAW     : {}", res.text);
            println!("POLISHED: {}", polished.text);
            0
        }
        Err(e) => {
            eprintln!("Transcription error: {e}");
            1
        }
    }
}

struct AppRuntime {
    cfg: Config,
    vocab: Vec<(String, String)>,
    snippets: HashMap<String, String>,
    engine: Option<Arc<Mutex<ParakeetEngine>>>,
    stats: Arc<Mutex<RuntimeStats>>,
    recorder: Recorder,
    last_delivery: Option<LastDelivery>,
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
    live_typed_chars: usize,
    live_typed_text: String,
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
            AppEvent::Hotkey(HotkeyEvent::Start) => {
                handle_start(&runtime, &pill, &tray, &watcher, &hk_tx);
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
                handle_cancel(&runtime, &pill, &tray, &watcher);
            }
            AppEvent::Hotkey(HotkeyEvent::Stop) => {
                handle_stop(&runtime, &pill, &tray, &watcher);
            }
            AppEvent::Tray(TrayAction::ToggleDictation) => {
                watcher.toggle_manual();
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
                runtime.lock().unwrap().last_delivery = None;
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
) {
    let (hwnd, app_name) = win32::foreground_app_identity();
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
            while !c.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(90));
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
                let mut s = st.lock().unwrap();
                if c.load(Ordering::Acquire) {
                    break;
                }
                let LiveTakeState {
                    committer,
                    live_typed_chars,
                    live_typed_text,
                    live_typing_paused,
                    live_typing_deferred_command,
                    used_stream,
                    fell_behind: _,
                } = &mut *s;
                let Some(cm) = committer.as_mut() else {
                    continue;
                };
                let confirmed = cm.update(snap.start_sample, &tr.words);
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
                if live_typing && !*live_typing_paused && !*live_typing_deferred_command {
                    let full_so_far = cm.committed_raw_text();
                    if *live_typed_chars == 0 && looks_like_command_start(&full_so_far, &snippets) {
                        *live_typing_deferred_command = true;
                        continue;
                    }
                    let needs_space = *live_typed_chars > 0 && !live_typed_text.ends_with([' ', '\n']);
                    let chunk = cm.format_live_chunk(&confirmed, needs_space);
                    if !chunk.is_empty() {
                        if inject::type_text_live(&chunk, target_hwnd) {
                            // Estimate one Backspace per scalar. Editor behavior varies.
                            *live_typed_chars += chunk.chars().count();
                            live_typed_text.push_str(&chunk);
                        } else {
                            *live_typing_paused = true;
                        }
                    }
                }
            }
        });
    }
}

fn handle_cancel(
    runtime: &Arc<Mutex<AppRuntime>>,
    pill: &Arc<PillController>,
    tray: &Option<Arc<TrayController>>,
    watcher: &Arc<HotkeyWatcher>,
) {
    let beep_on = {
        let mut rt = runtime.lock().unwrap();
        if !rt.recording {
            return;
        }
        rt.recording = false;
        rt.stream_cancel.store(true, Ordering::Release);
        rt.recorder.abort();
        rt.cfg.beep
    };
    beep::play(Cue::Stop, beep_on);
    pill.hide();
    watcher.notify_idle();
    if let Some(t) = tray {
        t.update(|v| {
            v.status = TrayStatus::Ready;
            v.tooltip = "Utterleaf (Rust) · Ready".to_string();
        });
    }
}

fn handle_stop(
    runtime: &Arc<Mutex<AppRuntime>>,
    pill: &Arc<PillController>,
    tray: &Option<Arc<TrayController>>,
    watcher: &Arc<HotkeyWatcher>,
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
        last_delivery,
        elapsed,
    ) = {
        let mut rt = runtime.lock().unwrap();
        if !rt.recording {
            return;
        }
        rt.recording = false;
        rt.stream_cancel.store(true, Ordering::Release);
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
            rt.last_delivery.clone(),
            rt.take_started.elapsed(),
        )
    };

    beep::play(Cue::Stop, cfg.beep);
    watcher.notify_idle();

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

    thread::spawn(move || {
        let decode_t0 = Instant::now();
        let (raw_text, live_typed_chars, live_typed_text, paused) = {
            let st = stream_state.lock().unwrap();
            let mut raw = String::new();
            let mut used_fast_tail = false;

            if st.used_stream
                && !st.fell_behind
                && let Some(cm) = st.committer.as_ref()
                && cm.committed_count > 0
                && cm.decode_start_sample < audio.len()
                && (audio.len() - cm.decode_start_sample) <= SAMPLE_RATE * 14
            {
                let tail_audio = &audio[cm.decode_start_sample..];
                if let Ok(eng) = engine_arc.lock()
                    && let Ok(tail_res) = eng.transcribe(tail_audio)
                {
                    raw = cm.combine_final_raw(cm.decode_start_sample, &tail_res.words);
                    used_fast_tail = true;
                }
            }
            if !used_fast_tail {
                if let Ok(eng) = engine_arc.lock()
                    && let Ok(full_res) = eng.transcribe(&audio)
                {
                    raw = full_res.text;
                }
            }
            (raw, st.live_typed_chars, st.live_typed_text.clone(), st.live_typing_paused)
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
                delivered_at: Instant::now(),
            });
            beep::play(Cue::Error, cfg.beep);
            let message = if text.is_empty() { "Check typed text" } else { "Use Copy last dictation" };
            pl.flash(PillKind::Error, message, Duration::from_secs(2));
            finish_tray(&tr, &rt_ref);
        };
        if paused {
            recover(&polished.text);
            return;
        }

        match &polished.command {
            CommandKind::Discard if polished.discarded => {
                if live_typed_chars > 0 {
                    let _ = inject::send_backspaces(live_typed_chars, target_hwnd);
                } else if let Some(prev) = last_delivery.as_ref().filter(|d| d.is_valid() && d.target_hwnd == target_hwnd) {
                    let _ = inject::send_backspaces(prev.char_len, target_hwnd);
                    rt_ref.lock().unwrap().last_delivery = None;
                }
                pl.flash(PillKind::Pasted, "Scratched", Duration::from_millis(900));
                finish_tray(&tr, &rt_ref);
                return;
            }
            CommandKind::ReplaceLast => {
                if let Some(prev) = last_delivery.as_ref().filter(|d| d.is_valid() && d.target_hwnd == target_hwnd) {
                    if inject::send_backspaces(prev.char_len, target_hwnd) {
                        let delivered = prepare_delivery(&polished.text, &CommandKind::None, false);
                        if inject::paste_text(&delivered, cfg.restore_clipboard) {
                            rt_ref.lock().unwrap().last_delivery = Some(LastDelivery {
                                char_len: delivered.chars().count(),
                                text: delivered,
                                target_hwnd,
                                delivered_at: Instant::now(),
                            });
                            beep::play(Cue::Ok, cfg.beep);
                            pl.flash(PillKind::Pasted, "Replaced", Duration::from_millis(900));
                            finish_tray(&tr, &rt_ref);
                            return;
                        }
                    }
                }
            }
            CommandKind::CorrectLast { target, replacement } => {
                if let Some(prev) = last_delivery.as_ref().filter(|d| d.is_valid() && d.target_hwnd == target_hwnd)
                    && let Some(updated) = replace_last_occurrence(&prev.text, target, replacement)
                {
                    if inject::send_backspaces(prev.char_len, target_hwnd)
                        && inject::paste_text(&updated, cfg.restore_clipboard)
                    {
                        rt_ref.lock().unwrap().last_delivery = Some(LastDelivery {
                            char_len: updated.chars().count(),
                            text: updated,
                            target_hwnd,
                            delivered_at: Instant::now(),
                        });
                        beep::play(Cue::Ok, cfg.beep);
                        pl.flash(PillKind::Pasted, "Corrected", Duration::from_millis(900));
                        finish_tray(&tr, &rt_ref);
                        return;
                    }
                }
                pl.flash(PillKind::Error, "Couldn't apply correction", Duration::from_millis(1800));
                finish_tray(&tr, &rt_ref);
                return;
            }
            _ => {}
        }

        if polished.text.is_empty() {
            pl.hide();
            finish_tray(&tr, &rt_ref);
            return;
        }

        let delivered = if live_typed_chars > 0 {
            let final_text = polished.text.clone();
            if !inject::reconcile_live(&live_typed_text, &final_text, target_hwnd) {
                recover(&final_text);
                return;
            }
            final_text
        } else {
            let same_window_recent = last_delivery
                .as_ref()
                .is_some_and(|d| d.is_valid() && d.target_hwnd == target_hwnd && !d.text.ends_with([' ', '\n']));
            let out = prepare_delivery(&polished.text, &polished.command, same_window_recent);
            let ok = inject::paste_text(&out, cfg.restore_clipboard);
            if !ok {
                let _ = inject::write_clipboard_text(&out);
                beep::play(Cue::Error, cfg.beep);
                pl.flash(PillKind::Error, "Copied to clipboard", Duration::from_secs(2));
                finish_tray(&tr, &rt_ref);
                return;
            }
            out
        };

        rt_ref.lock().unwrap().last_delivery = Some(LastDelivery {
            char_len: delivered.chars().count(),
            text: delivered,
            target_hwnd,
            delivered_at: Instant::now(),
        });
        beep::play(Cue::Ok, cfg.beep);
        pl.flash(PillKind::Pasted, "", Duration::from_millis(650));
        finish_tray(&tr, &rt_ref);
    });
}

fn finish_tray(tray: &Option<Arc<TrayController>>, runtime: &Arc<Mutex<AppRuntime>>) {
    let has_rec = runtime
        .lock()
        .unwrap()
        .last_delivery
        .as_ref()
        .is_some_and(LastDelivery::is_valid);
    if let Some(t) = tray {
        t.update(|v| {
            v.status = TrayStatus::Ready;
            v.tooltip = "Utterleaf (Rust) · Ready".to_string();
            v.has_recovery = has_rec;
        });
    }
}
