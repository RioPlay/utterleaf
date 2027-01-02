**v0.5.1** adds a native Linux app for KDE Plasma on Wayland, where the shortcut in earlier Linux downloads could not be selected.

- **Pick your shortcut:** Plasma asks for it in its own prompt. Ctrl+Super works as a tap to start and a tap to finish; set it from **Change shortcut**.
- **See it working:** a small bar shows the live microphone level, then the result. It never shows your words.
- **Settings window:** microphone, vocabulary, snippets, speech model and start at sign-in.
- **Private by design:** no remote control permission and no key listening. It never types for you. Dictated text goes to the clipboard and you press Ctrl+V.
- **Small:** no Python and no Rust packages. It needs GTK 4 and ALSA, which Plasma distributions usually include or offer.

Not supported by this app yet: GNOME, where text cannot be copied, and X11. Use the other Linux archive there. The Windows and macOS downloads are the same Python apps as v0.5.0.

Quit the older app before opening this one.

## Download and open

| Computer | Archive | After extracting the whole archive |
| --- | --- | --- |
| Windows x64 | `Utterleaf-windows-x64-cpu.zip` | Open `Utterleaf/utterleaf.exe` |
| macOS Apple Silicon | `Utterleaf-macos-arm64.tar.gz` | Run `./Utterleaf/utterleaf` |
| Linux x64, KDE Plasma on Wayland | `Utterleaf-rs-linux-x64.tar.gz` | Run `./Utterleaf-linux-x64/utterleaf` |
| Linux x64, X11 and other desktops (Ubuntu 24.04 or compatible) | `Utterleaf-linux-x64.tar.gz` | Run `./Utterleaf/utterleaf` |

Python is bundled in the archives above (keep `_internal` beside the executable), except `Utterleaf-rs-linux-x64.tar.gz`; the native Windows Rust edition (`desktop-rs/`) requires only its adjacent `onnxruntime.dll` and `onnxruntime_providers_shared.dll`. Speech model weights download only when explicitly requested and then run locally. `SHA256SUMS.txt` lists archive checksums.

## Platform setup

- **Windows:** `Ctrl+Win` is the default shortcut. GPU acceleration in the Python edition needs compatible CUDA libraries; CPU builds work without them.
- **macOS:** Apple Silicon only, with CPU inference. Grant Microphone and Accessibility permissions. The portable build is unsigned and not notarized.
- **Linux, native Rust app:** approve the shortcut when Plasma asks, then download a speech model from Settings.
- **Linux, Python app:** X11 needs a paste helper. Wayland requires XWayland, a desktop shortcut to the absolute executable path plus `--toggle`, `wl-clipboard`, and a compatible/configured paste helper. Native Wayland dictation still needs desktop-specific validation.

These are portable archives, not installers. All builds are unsigned. Source tests and packaged smoke checks do not establish physical microphone, assistive-technology, or every-editor delivery behavior on every desktop.

[Installation](https://github.com/RioPlay/utterleaf/blob/main/docs/installation.md) ·
[Wayland help](https://github.com/RioPlay/utterleaf/blob/main/docs/wayland.md) ·
[Screenshots](https://github.com/RioPlay/utterleaf/blob/main/docs/screenshots.md) ·
[Earlier releases](https://github.com/RioPlay/utterleaf/releases)
