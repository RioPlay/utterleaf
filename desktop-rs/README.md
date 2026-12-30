# Utterleaf Native Rust Desktop Port (`desktop-rs/`)

Zero-dependency native Windows port of Utterleaf desktop dictation.

## Design & Engineering Contracts

- **Zero external Cargo crates (`dependencies = {}`)**: pure Rust `std`, direct Win32 C-ABI bindings (`win32.rs`), direct dynamic `onnxruntime.dll` C-API vtable dispatch (`ort.rs` via `LoadLibraryW` + `OrtGetApiBase()->GetApi(17)`), and OS-native TLS 1.3 model downloads via `winhttp.dll` (`download.rs`).
- **Dual native binaries (~892 KB each, stripped fat-LTO)**:
  - `utterleaf-rs.exe` — pure Windows GUI subsystem (`PE_SUBSYSTEM=2`), zero console window flash on startup.
  - `utterleaf-rs-cli.exe` — console subsystem (`PE_SUBSYSTEM=3`) for `--doctor`, `--polish`, `--transcribe-wav`, `--bench-wav`, `--download-model`, and Win32 IPC controls (`--toggle`, `--settings`, `--copy-last`, `--forget-last`, `--quit`).
- **Zero-allocation persistent TDT decoder**: pins the 5 ONNX decoder input buffers once per utterance and mutates in place between `OrtApi::Run` calls (~20× real-time on CPU for both `parakeet-v2` and `parakeet-v3`, zero VRAM).
- **Hardened ingress, Unicode & failure contracts**:
  - Atomic `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` saves for `config.toml`, `dictionary.txt`, `snippets.txt`, and downloaded model files — failed writes or validation errors leave prior files intact.
  - Checked arithmetic & 128 MiB cap on WAV decoding (`audio.rs`); token-ID upper bound on `vocab.txt` (`ort.rs`); WinHTTP 30s timeouts and 1.5 GB per-file cap (`download.rs`).
  - UTF-8 char-boundary-safe text scanners (`polish.rs`) and Unicode-scalar backspace accounting (`app.rs` / `inject.rs`) verified on multi-byte (`café`, `—`) and 4-byte supplementary (`🚀`) scalars.
- **Fluid Per-Monitor DPI Dark-Glass UI**:
  - 60 FPS `UpdateLayeredWindow` floating waveform pill (`pill.rs`, active-monitor anchored, 0% idle CPU when hidden).
  - Double-buffered Windows 11 dark-titlebar Settings window (`settings_ui.rs`) with Per-Monitor DPI scaling (100%/125%/150%/200%+), animated pill toggles, 3D keycap badges, click-to-record hotkey capture, Refresh/Test microphone bar, optional auto-stop after silence pause, explicit WinHTTP model downloader with live progress + Cancel, live engine latency telemetry, and `Alt+1..4` / `Ctrl+S` / `Esc` shortcuts.

## Live typing on Windows

With the standalone **Right Ctrl** shortcut in **Hold** mode, hold Right Ctrl
to dictate and use Left Ctrl for application shortcuts. Utterleaf Settings
can still receive Right Ctrl when recording a shortcut.

Final paste checks that the window where you started dictation is still
foreground. If the check fails, use **Copy last dictation** from the tray
within two minutes.

During long sentences the preview moves forward at confirmed words, retaining
overlapping audio. If recognition falls behind the ten-second preview window,
preview continues and release rechecks the whole take. Unstable recognition can
still delay output. Voice commands may intentionally wait for release.

Release keeps the unchanged prefix and replaces the suffix starting at the
first difference. A change at the beginning can still require a full rewrite.
Keep the caret in place. The app checks the foreground window, but cannot
verify the field or selection within it. Editors may delete combining characters
and emoji differently. If input fails or an edit exceeds 4,000 Backspaces, use
**Copy last dictation** from the tray within two minutes and review the result.

## Build & Test (Windows PowerShell 5.1)

```powershell
Set-Location desktop-rs
cargo test
cargo build --release
```

## Usage

```powershell
# Launch silently to the system tray (GUI subsystem, no console window)
.\target\release\utterleaf-rs.exe

# Diagnostics, local polish, offline transcription, and deterministic benchmarks
.\target\release\utterleaf-rs-cli.exe --doctor
.\target\release\utterleaf-rs-cli.exe --polish "um how does utter leaf work"
.\target\release\utterleaf-rs-cli.exe --transcribe-wav sample.wav parakeet-v2
.\target\release\utterleaf-rs-cli.exe --bench-wav sample.wav parakeet-v2 5
.\target\release\utterleaf-rs-cli.exe --download-model parakeet-v2

# Control a running instance via zero-dependency Win32 IPC
.\target\release\utterleaf-rs-cli.exe --toggle
.\target\release\utterleaf-rs-cli.exe --settings
.\target\release\utterleaf-rs-cli.exe --quit
```

## Stage a local Windows x64 folder

Run from desktop-rs in Windows PowerShell 5.1 after building both executables.
Supply the package directory from the trusted Windows CPU onnxruntime 1.28.0
wheel and a new destination. The script checks pinned hashes for both DLLs
and the matching license, notices and privacy document. It does not download
anything. Use -BuildDir to select a build other than target\release.

```powershell
.\stage-portable.ps1 -RuntimeDir '..\..\Utterleaf\.venv\Lib\site-packages\onnxruntime' -Destination '.\target\portable\Utterleaf-Windows-x64'
```

Keep the folder together. Speech weights, preferences and user data are
separate. For an offline check use the staged CLI with --transcribe-wav,
a synthetic WAV and a previously installed model. Set UTTERLEAF_DATA_DIR
to a test directory containing only models\onnx-parakeet-v3, clear
UTTERLEAF_ORT_DLL and run outside any checkout with a Python environment
on the runtime search path. Check that a copy of the CLI without the DLLs
fails on the same input. The --version command does not load the runtime.
This local folder is unsigned and has not been tested on a clean Windows VM.

## Rust-only desktop release

The current preview targets Windows x64. macOS and Linux each need native
microphone capture, global shortcuts, delivery, desktop integration and
packaging before they enter the Rust release matrix.

Use the shared Utterleaf leaf-and-waveform mark for the tray, Settings and
Windows executable. Refresh the tray artwork from the repo root with
`python desktop-rs/artwork/export_icons.py` if the shared design changes.
This only regenerates checked-in artwork. The binaries require no Python runtime.

The GitHub Windows preview job builds on the Windows Server 2025 runner,
verifies the x64 CPU runtime and produces an unsigned ZIP and SHA-256 checksum.
Locally, run `desktop-rs/build-preview.ps1 -RuntimeDir <verified-wheel-directory>`
with x64 Cargo and llvm-rc on PATH. GNU toolchains also need llvm-cvtres. Pass the wheel's
`onnxruntime` directory. Extract the entire ZIP before launching
`Utterleaf\utterleaf-rs.exe`. Use the tray menu to select and download a
speech model if needed.

## Portable engine development

On macOS and Linux, build the offline CLI with
`cargo build --release --locked --bin utterleaf-rs-cli`. Set
`UTTERLEAF_ORT_LIBRARY` to the absolute path of a trusted local ONNX Runtime
library. The CLI supports `--doctor` and `--transcribe-wav`, using the same
verified local model layout and cleanup as Windows. The native engine
workflow checks library loading on macOS arm64 and Linux x64. Desktop
capture, shortcuts and delivery on those platforms are still in development.
