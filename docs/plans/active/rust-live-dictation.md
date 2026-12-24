# Rust live dictation fixes

Keep live typing moving across long sentences and pauses, suppress synthetic
hotkey feedback, and preserve unchanged text on release in desktop-rs.
Scope is streaming, app handoff, input generation and hotkey filtering.
Keep two-decode agreement, command deferral, foreground checks and local
processing. Never assume a lost preview window covered all the audio.

Accept when a simulated minute of uninterrupted speech commits throughout
without duplicate or missing words, a skipped window resumes, Win releases
include a tagged mask, and suffix edits handle Unicode and failure.
From desktop-rs run `cargo test --locked` and `cargo build --release --locked`.
Stop at local verification. Physical mic, real editors and Start Menu behavior
require interactive validation. No Python changes, packaging or publication.

## Local verification

Used the installed Rustup stable Windows gnullvm toolchain with cargo test
--locked (22 passed) and cargo build --release --locked --target-dir target/live-fix.
The existing GUI was running, so both binaries were copied from the release
subfolder to target/live-fix for local runtime discovery. CLI --doctor found ORT.
A local Parakeet v3 replay of synthetic English prose at one-second intervals
confirmed 178 words before stop and 180/180 after stop ignoring case and
punctuation, with zero overruns in 56 seconds. Synthetic number sequences
showed unstable numeric formatting. No real microphone or editor test.
Cargo clippy --locked --lib --tests reported errors in unchanged settings_ui,
tray and win32 code.
