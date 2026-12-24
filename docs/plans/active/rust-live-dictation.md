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

## Right Ctrl hold shortcut

Goal: keep the physical Right Ctrl dictation modifier out of other Windows apps.
Scope: Rust hotkey hook and user-facing shortcut documentation. Incoming text,
live delivery, final delivery and preferences keep their existing paths.
No T3 Code changes, publishing or installer work.

Acceptance: standalone Right Ctrl in Hold mode consumes key-down, repeats and
key-up for external windows. Release still ends the take. Left Ctrl and other
bindings pass through as before. Right Ctrl reaches Utterleaf Settings when
pressed there. Test cancellation and a focus change before release.

From desktop-rs run cargo test --locked --lib right_ctrl, cargo test --locked
--lib inject::tests, and cargo build --release --locked --target-dir
target/live-fix with the Windows gnullvm toolchain. Stop after local startup
verification and report the outstanding T3 Code microphone check.

The three Right Ctrl tests and two injection tests passed. The release
build started and stayed responsive as PID 13320. Its doctor output confirmed
Right Ctrl (Hold), live typing enabled, ONNX Runtime and local Parakeet v3.
The hook tests exercise the release event shared by both delivery modes.
Physical-mic live typing, final paste and shortcuts in T3 Code remain to be
checked in the running app.

## Ctrl+Win live preview delivery

The user reproduced shortcut activation while holding Ctrl+Win as live text
arrived in T3 Code. With live typing off, the preview pill still updated and
the shortcut did not fire in their check.

Send modifier releases and the associated text edit or paste chord in one
SendInput call. This removes the interval between separate calls while
retaining foreground checks, the existing recovery behavior and preferences.
Verify batch ordering with the injection unit tests and leave T3 Code
integration acceptance to a live-typing retest with Ctrl+Win.

## Windows preview delivery

Scope: Windows x64 Rust application, existing branded artwork, a verified
CPU runtime bundle and a GitHub Actions ZIP. macOS and Linux are separate
Rust port milestones. Python packages are outside the Rust release.

The user confirmed a live-typing take in T3 Code with the single-batch change
and observed no unintended shortcuts in that take. They also noticed a
large correction on release. A long take can still be substantially rewritten
when final punctuation, capitalization or recognition changes near its start.
Keep the prefix-based reconciliation for the preview. Track smaller final edits
as a follow-up, with editor selection and Unicode handling as acceptance checks.

Stop after the preview build, checksum and artifact are verified. Stable signing
and publication are separate release gates.
