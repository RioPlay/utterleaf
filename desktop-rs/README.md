# Utterleaf Native Rust Desktop Port (`desktop-rs/`)

Native Rust dictation with zero external Cargo crates. The Windows preview and
Apple Silicon developer build share a local speech engine. Linux x64 has a tray app.

## Windows design and engineering contracts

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

The current public preview targets Windows x64. The ad-hoc signed Mac build
is for local testing. Native editor and device checks, Developer ID signing
and notarization are still outstanding. The Linux tray app is a developer build.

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
local model layout and cleanup as Windows. On macOS and Linux the CLI and app check
the SHA-256 of each model file and use those exact bytes. The native engine
workflow checks runtime loading on macOS arm64 and Linux x64.

## Apple Silicon menu bar app (developer build)

Requires macOS 14 or newer, Xcode Command Line Tools and native arm64 Rust.
From `desktop-rs`, run the following with a local copy of the pinned
[ONNX Runtime 1.28.0 wheel](https://files.pythonhosted.org/packages/4e/eb/952314c451d9463e5c9aed9978eec76cf32930d407d9ab8700dd0f4ea1ea/onnxruntime-1.28.0-cp314-cp314-macosx_14_0_arm64.whl).
No Python install or network access is needed by the script or app.

```sh
bash build-macos.sh "$HOME/Downloads/onnxruntime-1.28.0-cp314-cp314-macosx_14_0_arm64.whl"
open target/Utterleaf.app
```

The script verifies the wheel, includes its runtime and notices, then signs
the library and app ad hoc. Move an existing output aside before rebuilding.
Without a wheel, supply a trusted absolute dylib path in `ort_path` in
`config.toml`, or set `UTTERLEAF_ORT_LIBRARY` when launching the bundled
executable from Terminal. A bundled library takes precedence. The portable
engine workflow packages a ZIP with this runtime and no speech weights.
Gatekeeper may block downloaded developer builds. Build locally for testing.

Install the five files from the exact
[Parakeet v2 export](https://huggingface.co/istupakov/parakeet-tdt-0.6b-v2-onnx/tree/onnx-asr-v0.13)
in `~/Library/Application Support/Utterleaf/models/onnx-parakeet-v2/`.
Use the actual file contents, including the large ONNX files.

- `config.json` and `vocab.txt`
- `nemo128.onnx`, `encoder-model.int8.onnx` and `decoder_joint-model.int8.onnx`

For [v3](https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/tree/onnx-asr-v0.13)
use `onnx-parakeet-v3` and set `model = "parakeet-v3"` in
`~/Library/Application Support/Utterleaf/config.toml`. Reopen after changing
files. Recording stays disabled if the runtime is missing or the model fails verification.
Open the menu for the error. Keep model files outside the signed bundle.

### Try it in TextEdit

1. Open a blank document. From the Utterleaf menu choose **Allow Accessibility
   for insertion**. In System Settings → Privacy & Security, allow Utterleaf
   under Accessibility. If denied, dictation remains available for manual copy.
2. Hold **Control-Shift-Space** to request Microphone access. Release and
   grant permission, then press again to record. A denial blocks capture.
   Change it under Privacy & Security → Microphone. Reopen if prompted.
   The registered shortcut needs no Input Monitoring permission. If unavailable,
   free the shortcut and reopen. The app never installs a keyboard monitor.
3. Wait for **Listening**, speak a short sentence and release on the last
   word. Check **Processing**, the last word, and a single insertion. Only
   the default microphone is used. A 160 ms tail, pending audio and half a
   second of silence go into the final local decode. Re-pressing during
   the tail continues the same take, up to ten minutes total. A changed
   field on re-press makes the combined result copy-only. Wait for
   **Processing** to finish before another hold. **Cancel recording**
   discards audio. Sleep or user switching instead finishes the recording
   and keeps any recognized words for manual copy.
4. Repeat and switch apps before release. Neither editor should receive the
   second take. Choose **Copy last dictation** within two minutes and verify
   the words, then **Quit Utterleaf**. Only explicit Copy writes to the
   clipboard. It replaces its contents and the copy may outlive the timer.

The app identifies the focused field before opening the microphone. It writes
once via `AXSelectedText` only if the same field and application are still
focused. Keep the caret in place. A selection may be replaced. The app checks
the resulting caret and reads back only the inserted range. If verification
is unavailable, **Copy last** may appear even after a successful write.
Check the editor before pasting. Secure fields, unsupported editors, lost
permissions and focus changes also use manual recovery.

**Retry recording** reprocesses the oldest failed take locally for manual
copy. Up to two failed recordings remain available in memory for two minutes
from capture end. Retry does not reset the timer. If both slots fill, retry
or wait for expiry before recording again. The last nonempty transcript
has a separate two-minute copy slot. No audio or transcript is saved to disk.

The app stops waiting after 60 seconds for a load or transcription. A stalled
decode triggers a fresh worker. If both workers stall, reopen the app. A
native call already in progress may hold its input until it returns or the
process exits. Quit clears recovery and waits up to five seconds for workers
to exit before forcing termination. No live typing, edits to earlier takes,
settings window, overlay or in-app download is included.

**Verification boundary.** Windows checks covered controller behavior with
fake input and editors. Apple Silicon Rust code was cross-checked and compiled
as a library on Windows. Native linking, ad-hoc signing, permission prompts,
real audio and final-word accuracy, physical shortcut handling, editor
delivery and clipboard behavior still need a Mac.

## Linux tray app (developer build)

Requires x64 Linux, Rust, the ALSA and GTK 4 development files
(`libasound2-dev libgtk-4-dev` on Debian and Ubuntu, `alsa-lib gtk4` on Arch)
and a Wayland desktop that provides the XDG GlobalShortcuts portal and the
data-control clipboard protocol. Build with a local copy of the pinned ONNX
Runtime 1.28.0 wheel listed in `.github/workflows/rust-portable-engine.yml`:

```sh
bash build-linux.sh ~/Downloads/onnxruntime-1.28.0-cp314-cp314-manylinux_2_27_x86_64.manylinux_2_28_x86_64.whl
./target/Utterleaf-linux-x64/utterleaf
```

Keep the folder together. At startup the app writes
`~/.local/share/applications/org.utterleaf.Utterleaf.desktop`, because portals
identify an app by its launcher. To uninstall, turn off start at login, then
delete that file, the folder and `~/.local/share/utterleaf`.

1. The desktop asks you to approve a shortcut. It suggests Ctrl+Shift+Space and
   you can choose other keys. The desktop owns this setting, so `hotkey` in
   `config.toml` is not used. Later, choose **Change shortcut** in the tray
   menu. The app learns when that shortcut is pressed or released and never
   sees another key. For Ctrl+Super on KDE Plasma, use **Change shortcut**: System
   Settings can record a modifiers-only chord but the first prompt cannot.
2. Without a model, choose **Download speech model**. `curl` fetches the pinned
   files over HTTPS and only files matching their SHA-256 are installed. The
   same step is `utterleaf-cli --download-model parakeet-v2`. Nothing is
   downloaded without one of these requests.
3. Hold the shortcut, speak and release. Or tap it, speak and press again. Set
   `mode` to `hold` or `toggle` to allow only one. KDE reports a modifiers-only
   chord when it is let go, so Ctrl+Super works as a tap but cannot be held.
   4. When the indicator says **Copied**, press Ctrl+V where you want the text.

A small indicator above the panel shows a live microphone level while listening,
then transcription and the result. It never shows dictated text, never takes
focus and lets clicks through. Flat bars mean the microphone is silent, and it
says so after three seconds. Set `indicator = false` to turn it off. Desktops
without the layer-shell protocol, such as GNOME, show only the tray icon.

### Settings

Click the tray icon or start Utterleaf again. Starting it yourself opens the
window too, while starting at login stays in the tray. The window sets the
microphone, how the shortcut behaves, the indicator, start at login, text
cleanup, vocabulary, snippets and the speech model. **Change** opens the
desktop's own shortcut editor.

- Nothing is written until **Save**. Changes then apply to the next dictation.
  Choosing another model reloads the speech engine, which takes a few seconds.
- **Reset to defaults** also waits for **Save**. It keeps vocabulary, snippets
  and downloaded models.
- **Test microphone** opens the chosen input for up to ten seconds, shows its
  level and keeps nothing.
- A chosen microphone that is not connected stops the recording from starting,
  rather than falling back to another input.
- Start at login is `~/.config/autostart/org.utterleaf.Utterleaf.desktop`.

The window is a separate program, `utterleaf-settings`, so GTK never loads into
the process that records. Test it with
`cargo test --bin utterleaf-settings --features linux-settings`.

The app never types or presses keys. Doing so on Wayland needs the desktop's
remote control permission, which would let it press any key in any window. It
only places text on the clipboard, needs no permission for that, and never reads
what is already there. The text is marked as sensitive so that Klipper leaves it
out of its history. Limits:

- Each dictation replaces the clipboard. `restore_clipboard` has no effect here.
- The text leaves the clipboard when you copy something else or quit the app.
- An interrupted recording is not copied until you choose **Copy last dictation**.
- Locking the screen ends a recording and keeps its text for copying.
- There is no live typing.
- Checked on KDE Plasma 6.8 only. X11 sessions are not supported. GNOME does not
  offer data-control, so text cannot be copied there yet. Some wlroots
  compositors lack the shortcut portal.
