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

## Final decoder failure recovery

On Rust preview base b478164, an injected final decoder error followed the
empty-text path and cleared the previous recovery entry if live typing had
paused. The baseline source probe reproduced that loss after a successful
decode and before another successful decode.

Keep the streaming tail retry against the complete take. If final decoding
fails, show an error before polishing or delivering text. When live typing may
have changed the target, keep the previous transcript available for copying
and disable in-place commands against that receipt. A later delivery and a
receipt for a different window keep their existing behavior.

Verify offline using the installed Windows gnullvm compiler and Cargo:
`cargo test --offline --locked --manifest-path desktop-rs/Cargo.toml --lib -- app::tests streaming::tests`
from the repository root with RUSTC set to the gnullvm toolchain's rustc.exe.
Sixteen focused tests passed across 11 app tests and 5 streaming tests. The check injected decoder results and editor
input outcomes and exercised receipt handling and spacing. Live ONNX,
microphone, and editor validation are separate.

Stop at this local checkpoint.

## Final paste after switching windows

Dispatch final clipboard paste only while the take's original top-level
window is foreground. Recheck after clipboard work and before sending the
input batch. Leave failed ordinary dictation available via **Copy last
dictation**, even with live typing off. Keep clipboard restoration preference
and the existing Windows input mechanism.

Verify with the offline gnullvm library tests filtered to the app, streaming,
injection and hotkey modules. A focus mismatch before publishing must skip
the clipboard write. A mismatch during publication must skip dispatch. A
matching target must dispatch. The new regression first failed on the
unexpected clipboard write. All 27 focused checks and the Windows binary
compile check passed after the focus and correction fixes.

Stop at the local Windows source fix. Windows focus and input dispatch are
separate calls, and the top-level check cannot detect a moved caret or a field
change within the original window. Test with live typing off by holding
dictation in one editor, switching to another before release, and checking
that the second editor stays untouched and the transcript can be copied.
Also start and stop from the tray with the original editor active when opening
the menu. The tray must carry the window captured before opening its menu
and may restore focus while the tray still owns it. The manual toggle test
checks target propagation and the existing IPC toggle. Native tray focus
behavior remains to be verified.

### Recovery after a failed voice correction

For a correction or replacement with a valid edit receipt, make one attempt
to delete and paste. If either step fails, keep the proposed replacement
available to copy and retire the edit receipt. A subsequent command must
not backspace based on the old receipt. Preserve existing behavior when
there is no editable receipt or there is no matching text to correct.

The regression first reproduced the stale receipt. It covers failure after
backspacing, a failed backspace with no paste attempt, and a successful
replacement with a new editable receipt.

## Overlapping takes

A take can start while the previous one is still decoding. The older take's
Backspaces must never reach the newer take's text. Stopped takes now finish in
the order they stopped, and a take types live only after every earlier take has
finished; its confirmed words wait until then. Any live write retires the prior
edit receipt for that window, so a voice command edits only text still at the
caret. One record of the last editor write supplies spacing, and a recovery-only
entry no longer replaces it. A late result leaves the newer recording's pill and
tray status alone.

Cost: during an overlap the newer take's live text starts later, by the older
take's remaining decode time. Verified with the focused app, streaming,
injection and hotkey tests and stubbed editor input. Two quick takes in a real
editor are unchecked.

Known gap, older than this change: Windows does not acknowledge a paste. If the
target editor is still busy when the next take writes the clipboard, both queued
Ctrl+V events can paste the newer text, and a later scratch then counts the
wrong characters.

## Replay measurements and pause fixes

The ignored `replay` test in `app.rs` streams a WAV through the live typing path
and compares it with one full decode. Four Windows speech-synthesizer passages
with Parakeet v3 on this PC: first live text at 1.05 s of audio, release decode
130-380 ms for takes under 27 s. Synthetic speech only; no microphone or editor.

A long pause doubled words ("First point point") and dropped a last word from
live text. A period arriving after the pause stretched the word's end time, so
the overlap no longer matched it, and the last word waited for a successor that
came after the window moved. Punctuation more than 0.5 s late no longer moves a
word's end, and a last word with 1.5 s of audio after it is confirmed.

Still open:
- A 12 s pause overruns the 10 s preview window, so release re-decodes the whole
  take (1.4 s for 30 s) and here rewrote 121 of 132 characters to add one period.
  Skipping the silence is unsafe on decoder output alone: this model sometimes
  returns nothing for a window that contains speech.
- A number spoken across the confirmed boundary can stitch badly: "four
  fifteen" became "four 415". The full decode gave "4.15".

## Last words at release

Stopping the recorder left the capture loop at once and never read the buffers
the device handed back, and there was no release tail, so the end of a take could
be lost. A finished take now keeps capturing for 160 ms (the Python app's tail),
stops the device and collects every buffer in the order it was queued. Cancel
skips the tail. Release-to-text takes 160 ms longer. Tested with a stand-in
input device; a real microphone is unchecked.

Releasing mid-speech also lost words in the final decode, not only in capture.
Over 172 release points in four synthetic recordings, the last three finished
words were checked: the tail decode missed 25; with 0.5 s of silence appended it
missed 17 at the same speed, a full decode 18 and a full decode stitched to the
live text 21 at two to three times the time. The release decode now pads.
Set UTTERLEAF_REPLAY_CUTS=1 on the replay test to repeat the count.
