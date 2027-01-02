<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/wordmark-inverse.png" />
    <img src="docs/assets/brand/wordmark.png" width="340" alt="Utterleaf — Let ideas speak" />
  </picture>
</p>
<p align="center"><img src="docs/assets/brand/utterling-default.png" width="88" alt="Utterling, your leafy dictation companion" /></p>
<p align="center"><strong>A little leaf. A lot less typing.</strong><br />Private, on-device dictation for Windows, macOS, and Linux, plus an Android keyboard with offline dictation.</p>
<p align="center">
  <a href="#download"><strong>Download</strong></a> ·
  <a href="docs/user-guide.md">How to use it</a> ·
  <a href="docs/screenshots.md">Take a look</a> ·
  <a href="docs/README.md">Help & docs</a>
</p>

> **Desktop 0.4.6 RC5 is being prepared locally.** It combines the desktop
> modernization work with the published RC4 security and delivery fixes, and adds
> an explicit vocabulary correction form. RC5 is not published. The
> [Windows RC4 preview](https://github.com/RioPlay/utterleaf/releases/tag/desktop-v0.4.6-rc.4)
> remains available; stable v0.4.5 remains the default download. See the
> [candidate notes](packaging/preview-notes.md).

Speak into the app you're already using. Utterleaf turns your words into text,
then gets out of the way. No account, no cloud transcription, and no saved audio
history. Your microphone closes between takes.

## Desktop and Android

| Desktop dictation | Android keyboard |
| --- | --- |
| <img src="docs/assets/screenshots/dictation-dark.png" width="460" alt="Utterleaf desktop dictation settings on Windows" /> | <img src="docs/assets/screenshots/android-voice-edit-alpha11.png" width="230" alt="Utterleaf Android voice transcript editor and keyboard with sample text" /> |
| Hold a shortcut and speak naturally; the local result goes to your selected text field. | Type directly with the Android keyboard, then add optional offline English voice when you choose. |

The desktop capture is from the Windows app. The Android capture shows local
transcript editing in an emulator with sample text. [Android setup
and current limits](docs/mobile.md) · [Keyboard roadmap](docs/mobile-roadmap.md)

## Download

Desktop archives include Python, except the native Rust one. Extract the **whole archive**, then open Utterleaf.
On Android, install the signed APK and follow its keyboard setup.

| Platform | Download | Setup |
| --- | --- | --- |
| Windows x64 | [Windows ZIP](https://github.com/RioPlay/utterleaf/releases/latest/download/Utterleaf-windows-x64-cpu.zip) | Open `Utterleaf/utterleaf.exe` |
| macOS Apple Silicon | [macOS archive](https://github.com/RioPlay/utterleaf/releases/latest/download/Utterleaf-macos-arm64.tar.gz) | [Permissions & launch](docs/installation.md#macos) |
| Linux x64, KDE Plasma on Wayland | [Native Rust archive](https://github.com/RioPlay/utterleaf/releases/latest/download/Utterleaf-rs-linux-x64.tar.gz) | Open `Utterleaf-linux-x64/utterleaf` · [Guide](desktop-rs/README.md#linux-tray-app-developer-build) |
| Linux x64, X11 and other desktops | [Linux archive](https://github.com/RioPlay/utterleaf/releases/latest/download/Utterleaf-linux-x64.tar.gz) | [X11 setup](docs/installation.md#linux) · [Wayland setup](docs/wayland.md) |
| Android ARM64 / x86_64 | [Signed Android 0.1.0 APK](https://github.com/RioPlay/utterleaf/releases/download/android-v0.1.0/Utterleaf-Android-0.1.0.apk) | [Setup & current limits](docs/mobile.md) |

Linux builds target Ubuntu 24.04 or compatible distributions. Downloads are
unsigned on desktop; the Android APK is signed. macOS is not notarized. On KDE Plasma
the native Rust app asks for its shortcut and copies text for you to paste. Other
Wayland desktops need manual shortcut and paste setup and XWayland.
[Release notes & checksums](https://github.com/RioPlay/utterleaf/releases/latest).
The separate Windows RC, once published, is a prerelease and does not replace
these stable `latest` downloads.

## Your first words on desktop

1. **Open Utterleaf.** Fresh profiles stay offline. In **Speech & privacy**, choose
   **Download selected model…** and approve that one-time installation. Once installed,
   recognition works offline. Automatic missing-model downloads remain optional.
2. **Check your microphone.** Click the tray leaf, then **Test microphone**.
3. **Click a text field and speak.** Hold **Ctrl+Win** on Windows or
   **Ctrl+Shift+Space** on macOS/X11, wait for Listening or the start sound, and
   release when finished. Prefer a toggle? Choose **Press to start / stop**.
   On Wayland, use your configured desktop shortcut instead.

## Small touches that help

| Speak naturally | Make it yours | Find your way back |
| :--- | :--- | :--- |
| <img src="docs/assets/brand/utterling-listening.png" width="72" alt="Utterling listening" /> | <img src="docs/assets/brand/utterling-typing.png" width="72" alt="Utterling typing" /> | <img src="docs/assets/brand/utterling-thinking.png" width="72" alt="Utterling thinking" /> |
| Say punctuation and bullet lists. Keep the desktop quiet, or enable recording guidance and dictation preview. | Add names and phrases to your vocabulary. Turn cleanup off when you want the model transcript unchanged. | Copy the latest dictation within two minutes. Restore defaults without losing vocabulary, models, or privacy preferences. |
| [Dictation basics](docs/user-guide.md#dictate-and-recover-text) | [Voice commands](docs/user-guide.md#voice-commands) | [Settings & recovery](docs/user-guide.md#settings-and-recovery) |

## Know your leaf

The small leaf in your system tray shows what Utterleaf is doing. Click it to
open Settings; use the tray menu to copy or forget your latest dictation.

| <img src="docs/assets/brand/tray-idle.png" width="32" alt="Green ready icon" /> Ready | <img src="docs/assets/brand/tray-recording.png" width="32" alt="Recording icon with a dot" /> Recording | <img src="docs/assets/brand/tray-busy.png" width="32" alt="Processing icon with three dots" /> Processing | <img src="docs/assets/brand/tray-error.png" width="32" alt="Error icon with an exclamation mark" /> Needs attention |
| --- | --- | --- | --- |
| Ready for a take | Capturing your voice | Loading or transcribing | Check the status message |

The dot, three dots, and exclamation mark help distinguish states without relying
only on color. Offline use is normal—not an error.
[Icon meanings & next steps](docs/status-guide.md).

Recognition runs locally. Recent output is held temporarily in memory; text you
copy may remain in your OS clipboard history. GPU acceleration needs compatible
CUDA libraries; the Windows download also works on CPU, and macOS currently uses
CPU inference. [Privacy & usage](docs/user-guide.md) · [GPU setup](docs/installation.md).

## Keep growing

[Roadmap](docs/roadmap.md) · [Contribute & build](docs/development.md) ·
[Desktop plan](docs/desktop-roadmap.md) · [Mobile plan](docs/mobile-roadmap.md) ·
[Mobile keyboard](docs/mobile.md) · [Ideas](docs/ideas.md) ·
[Platform testing](docs/platform-testing.md) · [Brand & artwork](docs/branding.md) ·
[Report a problem](https://github.com/RioPlay/utterleaf/issues)

Utterleaf is [Apache-2.0 licensed](LICENSE), © 2026 RioPlay. See [NOTICE](NOTICE)
for attribution. Downloads include third-party notices; model weights are separate.
The separate [native OBS development module](native/obs-plugin/README.md) is
GPL-2.0-or-later under its own [license](native/obs-plugin/COPYING). Its binary is
not included in app downloads; native redistribution review remains open.
