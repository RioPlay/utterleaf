**v0.5.0** overhauls the Utterleaf desktop voice experience with local Parakeet TDT v2/v3 ONNX recognition, incremental streaming decode, hybrid hold/tap-to-lock activation, voice snippets, dark-glass UI surfaces, and a zero-dependency native Windows Rust edition (`desktop-rs/`).

- **Local Parakeet TDT v2/v3 ONNX engine:** Guided `parakeet-v2` (English) and `parakeet-v3` (multilingual) model packs run locally on CPU via `onnx-asr 0.13.0` and `onnxruntime 1.28.0` alongside `faster-whisper`, with pinned model revisions, silence hallucination gating, and explicit user-initiated downloads (`allow_network = false` by default).
- **Instant-release incremental streaming & opt-in Windows live typing:** Sentence-anchored LocalAgreement-2 streaming confirms stable words during recording so release decodes only the trailing tail, falling back to full-take decoding if recognition ever falls behind. Optional `live_typing` (off by default) types confirmed prefixes incrementally and updates only the changed suffix on release.
- **Reliable `Ctrl+Win` & hybrid activation:** Fixes Windows `Ctrl+Win` Start Menu suppression across press/release orders, moves hotkey callbacks off the low-level hook thread, and adds `hybrid` activation (hold to talk, or quick tap to lock hands-free; `Esc` cancels).
- **Voice snippets & technical commands:** Adds local `snippets.txt` triggers (preserved across Reset to defaults), spoken casing commands (`camel case`, `snake case`, `kebab case`), `"Correct [old] to [new]"` last-occurrence edits, and spoken question detection.
- **Modern dark-glass UI & active-monitor pill:** Refreshes Settings with native Windows 11 dark titlebars, high-DPI scaling, click-to-record hotkey capture, and an active-monitor floating waveform pill with 0% idle CPU when hidden.
- **Native Windows Rust edition (`desktop-rs/`):** Includes a zero-external-Cargo-dependency native Windows port (`utterleaf-rs.exe` and `utterleaf-rs-cli.exe`, ~892 KB binaries + hash-verified ONNX Runtime 1.28.0 portable staging via `desktop-rs/stage-portable.ps1`).
- **Security & packaging:** Updates `filelock` to `4.3.0` across `pyproject.toml` and Windows build pins, and retains verified third-party license notices.

No ambient recording, passive typing collection, cloud fallback, or permanent transcript logging is added. Quit the older app before extracting and reopening this update.

## Download and open

| Computer | Archive | After extracting the whole archive |
| --- | --- | --- |
| Windows x64 | `Utterleaf-windows-x64-cpu.zip` | Open `Utterleaf/utterleaf.exe` |
| macOS Apple Silicon | `Utterleaf-macos-arm64.tar.gz` | Run `./Utterleaf/utterleaf` |
| Linux x64 (Ubuntu 24.04 or compatible) | `Utterleaf-linux-x64.tar.gz` | Run `./Utterleaf/utterleaf` |

Python is bundled in the cross-platform archives above (keep `_internal` beside the executable); the native Windows Rust edition (`desktop-rs/`) requires only its adjacent `onnxruntime.dll` and `onnxruntime_providers_shared.dll`. Speech model weights download only when explicitly requested and then run locally. `SHA256SUMS.txt` lists archive checksums.

## Platform setup

- **Windows:** `Ctrl+Win` is the default shortcut. GPU acceleration in the Python edition needs compatible CUDA libraries; CPU builds work without them.
- **macOS:** Apple Silicon only, with CPU inference. Grant Microphone and Accessibility permissions. The portable build is unsigned and not notarized.
- **Linux:** X11 needs a paste helper. Wayland requires XWayland, a desktop shortcut to the absolute executable path plus `--toggle`, `wl-clipboard`, and a compatible/configured paste helper. Native Wayland dictation still needs desktop-specific validation.

These are portable archives, not installers. All builds are unsigned. Source tests and packaged smoke checks do not establish physical microphone, assistive-technology, or every-editor delivery behavior on every desktop.

[Installation](https://github.com/RioPlay/utterleaf/blob/main/docs/installation.md) ·
[Wayland help](https://github.com/RioPlay/utterleaf/blob/main/docs/wayland.md) ·
[Screenshots](https://github.com/RioPlay/utterleaf/blob/main/docs/screenshots.md) ·
[Earlier releases](https://github.com/RioPlay/utterleaf/releases)
