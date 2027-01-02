# Rust Linux desktop

- **Goal:** replace the Python app on Linux with a native tray app whose
  shortcut is selectable on Wayland.
- **Area:** `desktop-rs/src/linux/`, `desktop-rs/build-linux.sh`, and the Unix
  model verification in `ort.rs` and `verified_model.rs`.
- **Constraints:** no Cargo dependencies, no global key listening, no
  unverified model loading, no helper programs for shortcuts or clipboard, no
  remote control permission or synthetic keys. Windows
  and macOS behavior is unchanged.
- **Acceptance:** the desktop's own prompt sets the shortcut; hold, speak and
  release copies text that Ctrl+V pastes in a native Wayland editor; declining
  the prompt leaves a clear message and a way to ask again.
- **Verification:** from `desktop-rs`, `cargo test --locked --lib`,
  `cargo test --locked --bin utterleaf-settings --features linux-settings`,
  `cargo clippy --locked --lib --bins --tests --features linux-settings`, and `bash build-linux.sh <wheel>`.
- **Done:** the indicator, a layer-shell surface drawn with Cairo and Pango
  because a GTK window on Wayland cannot avoid focus, and the GTK 4 settings
  window, a separate program that talks to the tray app over its own pipes.
- **Next:** confirmed takes, then a clipboard route for GNOME.
- **Non-goals:** live typing, wlroots compositors without the portals.
- **Stop:** once a real KDE Plasma take is confirmed by the user.

## Release

Tagged builds publish `Utterleaf-rs-linux-x64.tar.gz` beside the Python archive.
It suits KDE Plasma on Wayland. The Python archive still serves X11 and GNOME.

## Retiring Python on Linux

Keep shipping the Python archive until this app has confirmed takes on GNOME and KDE. GNOME needs another way to reach
the clipboard first. Then remove the Linux leg from
`build.yml` and the Linux branches from `utterleaf/`.
