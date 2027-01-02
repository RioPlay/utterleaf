# Changelog

## Unreleased

- Add a native Rust app for Linux on KDE Plasma Wayland (`Utterleaf-rs-linux-x64.tar.gz`): a shortcut chosen in the desktop's own prompt, including Ctrl+Super, an on-screen microphone level, and a GTK 4 settings window. It needs no remote control permission and never types for you: dictated text goes to the clipboard.
- Join the Rust macOS and Linux work with `main`, so all desktop Rust code is built and tested from one branch.

## 0.5.0

- Add local Parakeet TDT v2 (English) and v3 (multilingual) ONNX speech recognition (`onnx-asr 0.13.0`, `onnxruntime 1.28.0`) alongside `faster-whisper`, keeping network access disabled unless explicitly requested for model downloads.
- Add sentence-anchored LocalAgreement-2 incremental streaming decode (`utterleaf/streaming.py`) with full-take fallback and optional Windows `live_typing` suffix updates.
- Fix Windows `Ctrl+Win` Start Menu suppression across press/release sequences, move hotkey dispatch off the low-level hook thread, and add `hybrid` hold/tap-to-lock activation.
- Add local voice snippets (`utterleaf/snippets.py`), spoken casing commands (`camel case`, `snake case`, `kebab case`), `"Correct [old] to [new]"` replacement, and question-mark detection.
- Rebuild desktop dark-glass Settings theme, click-to-record hotkey capture, async Windows audio cues, and active-monitor 0%-idle-CPU floating waveform pill.
- Add zero-external-Cargo-dependency native Windows Rust desktop port (`desktop-rs/`, `utterleaf-rs` and `utterleaf-rs-cli`) with hash-verified ONNX Runtime 1.28.0 portable staging (`desktop-rs/stage-portable.ps1`).
- Bump `filelock` to `4.3.0` to resolve upstream advisories while retaining verified Windows runtime and third-party license notices.

## 0.4.6 pre-release series (consolidated into 0.5.0)

- Modernize the desktop shell, landing/status surface, Settings, recovery flows,
  and supporting windows while preserving the established Tk architecture.
- Present Ready, Listening, Processing, and Error consistently, with bounded IPC
  status snapshots and privacy-safe model presentation.
- Add guided fixed-catalog model inventory/download presentation and clearer
  microphone, save, backup, diagnostic, and file-transcription recovery.
- Revalidate the effective OS-default input route before each deliberate stream
  preparation; missing or ambiguous named microphones continue to fail closed.
- Expand keyboard access, focus visibility, Settings search, section-level reset,
  deterministic UI captures, and regression coverage.
- Keep removal/update lifecycle, tray dictation controls, native device identity,
  signing, physical-device, assistive-technology, mixed-DPI, and cross-platform
  installed-build acceptance behind their documented release gates.

## 0.3.1

- Find the Linux NVIDIA toolkit installed at `/opt/cuda` (Arch) in addition to `/usr/local/cuda`.
- Frozen builds now tell the truth about CUDA: the hint names the distro toolkit (`sudo pacman -S cuda cudnn`) or the bundle flag, not `pip install 'utterleaf[cuda]'`.
- Added `utterleaf --cuda-setup` and a **Set up NVIDIA GPU…** button in Settings that print distro-aware steps to enable the GPU, plus `scripts/cuda-setup.sh` which installs CUDA automatically.
- Quiet the microphone input-overflow warning that ALSA-to-Pulse bridging fires once at stream open; real overflows still warn.

## 0.3.0

- New brand icon: a leaf with a speaking-mouth cutout, used for the tray, the Settings window, and the Windows executables.
- Show the tray icon on Linux Wayland desktops (KDE, and GNOME with the AppIndicator extension): the frozen build selects the StatusNotifierItem backend, and `--doctor` prints which backend it picked.
- Reply to recording IPC commands before slow microphone probing, so `utterleaf --toggle` no longer reports a false "not running".
- Find NVIDIA CUDA libraries on Linux without setting `LD_LIBRARY_PATH`.
- Ship the readme and third-party license notices with the macOS and Linux binaries as well as Windows.

## 0.2.5

- Record at the input device's native sample rate and convert to 16 kHz for transcription, including anti-alias filtering.
- Prevent Xorg tray title encoding crashes at startup and on status changes.
- Report microphone initialization failures separately from model failures and continue model initialization.
- Test extracted Linux binaries with the tray both enabled and disabled.

## 0.2.4

- Bundle both pynput Xorg backends and the correct pystray Xorg backend in Linux binaries.
- Use compositor-configured desktop shortcuts (`utterleaf --toggle`) on Wayland instead of unreliable XWayland global key listening.
- Gate Linux releases on frozen Settings and app startup, IPC control, and clean shutdown tests under X11 and the Wayland session branch.

## 0.2.2

- Renamed Mindict to Utterleaf before the first public release, including commands and application data paths.

- Fixed Windows indicator corner clipping and long captions in the Tk indicator.
- Preserved contractions and sentence spacing, including after long recordings; kept list mentions as prose.
- Improved Linux paste selection and cross-platform checks.
- Removed PyAV/FFmpeg and its GPL codec payload from Windows distributions.
- Automated third-party notices and license collection for binary builds.
- Relicensed from MIT to Apache License 2.0.
