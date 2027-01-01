# Desktop voice experience & reliability overhaul

Substantial-task contract for the desktop voice-experience, Parakeet ONNX,
streaming reliability, voice-workflow, and modern dark-glass UI overhaul.

## Goal

Make Utterleaf desktop dictation feel instantaneous, fluid, unobtrusive, and
deterministically reliable while saving maximum daily time via local-first voice
workflows:

1. **Zero-bug, zero-Start-Menu `Ctrl+Win` & Hybrid Hold/Tap-to-Lock**:
   - Fix `HotkeyWatcher._win32_filter` swallowing `pynput`'s `SystemHook.SuppressException`
     so `Win` suppression actually works on Windows and never opens the Start Menu
     regardless of press/release order.
   - Move `on_start`/`on_stop`/`on_cancel` callbacks off the `WH_KEYBOARD_LL` hook
     thread onto a single ordered worker so microphone startup never trips Windows'
     low-level hook timeout.
   - Add `mode = "hybrid"` (hold to talk, OR quick tap < 300ms to lock hands-free;
     tap again to stop, Esc to cancel) with distinct teal `"locked"` pill and
     double-chime audio cue.
2. **Instant-release background incremental decoding (zero audio loss, 100% single-pipeline polish)**:
   - While recording, `StreamCommitter` confirms stable raw words in memory via
     LocalAgreement-2 and advances the audio anchor (`Recorder.snapshot_from`).
   - On release, if the anchor stayed inside the live buffer (`not fell_behind`),
     decode ONLY the tiny uncommitted tail (~100ms), merge `raw_committed + raw_tail`,
     and run the **single authoritative `polish()` + verified `paste()` pipeline**
     so vocabulary, snippets, commands, corrections, Markdown, code style, and
     `edit_target` receipts behave identically on 2-second and 2-minute takes!
   - If the anchor ever falls behind, fall back seamlessly to decoding the complete
     sealed audio / `CaptureStore` — **zero words ever dropped**.
   - Keep `live_preview` honest: when enabled, show live confirmed words in memory/pill
     or opt-in live typing cleanly without hijacking review mode, without mutating
     `edit_receipt` with stale state, without retrying `"uncertain"` dispatches, and
     always clearing `_final_requested` + streaming state on every exit/cancel path.
3. **High-ROI local voice time-savers**:
   - **Voice snippets** (`utterleaf/snippets.py` + `snippets.txt` + Settings UI):
     whole-take triggers expand literally (multi-line `\n` supported, bounded size,
     plain-text warning, preserved on Reset to defaults).
   - **Technical prose & casing commands** (`utterleaf/polish.py`):
     fix `_apply_vocabulary` regex backslash safety (`lambda _: written`) and
     single-pass matching; add explicit spoken casing commands (`camel case ...`,
     `snake case ...`, `kebab case ...`) that work cleanly inside IDE chat & code.
   - **Distinct Windows audio cues** (`utterleaf/beep.py`):
     fix `winsound.PlaySound(..., SND_MEMORY | SND_ASYNC)` `RuntimeError` so start,
     stop, lock, ok, and error cues actually play smoothly on Windows.
   - **Active-monitor, 0%-idle-CPU dark-glass waveform pill** (`utterleaf/indicator.py`):
     anchor to focused window's monitor work area (`MonitorFromWindow` + `GetMonitorInfoW`),
     reuse GDI DIB surface (zero per-frame handle churn), stop Win32 timer when hidden
     and wake via `PostMessageW(WM_APP)` (0% idle CPU), measure caption pixel bounds
     so error/clipboard toasts never clip, and reset waveform energy on `Recorder.start()`.
   - **Honest Settings & Tray UX** (`utterleaf/settings_ui.py`, `utterleaf/app.py`):
     disable Copy/Forget tray recovery items when empty/expired; fix stale countdown
     and sound-toggle copy in Settings.

## Area

- `utterleaf/beep.py`, `tests/test_beep.py`
- `utterleaf/indicator.py`, `tests/test_indicator.py`
- `utterleaf/snippets.py`, `tests/test_snippets.py`
- `utterleaf/hotkey.py`, `tests/test_hotkey.py`
- `utterleaf/audio.py`, `tests/test_audio.py`
- `utterleaf/streaming.py`, `tests/test_streaming.py`
- `utterleaf/transcribe.py`, `tests/test_transcribe.py`
- `utterleaf/inject.py`, `tests/test_inject.py`
- `utterleaf/polish.py`, `tests/test_polish.py`
- `utterleaf/dictation_spacing.py`, `tests/test_dictation_spacing.py`
- `utterleaf/config.py`, `utterleaf/settings.py`, `utterleaf/settings_ui.py`, `utterleaf/app.py`

## Constraints

- Security first, privacy second, convenience third. No ambient recording, passive
  typing collection, cloud fallback, or permanent transcript history.
- Reset to defaults must never delete models, vocabulary, or user snippets.
- Desktop scope only (`utterleaf/`, `tests/`); do not touch `mobile/android/`.
- Preserve existing config/backup/CLI compatibility and all passing tests.

## Acceptance

- All P0/P1 findings from the multi-provider audit resolved and covered by regression tests.
- Full desktop pytest suite passes cleanly (`.\.venv\Scripts\python -m pytest`).
- Independent cross-provider code review clears the final diff with zero unresolved P0/P1 issues.

## Verification

- `.\.venv\Scripts\python -m pytest tests/test_beep.py tests/test_snippets.py tests/test_hotkey.py tests/test_streaming.py tests/test_indicator.py tests/test_inject.py tests/test_polish.py tests/test_dictation_spacing.py tests/test_audio.py tests/test_transcribe.py tests/test_app.py tests/test_settings.py tests/test_config.py tests/test_privacy.py tests/test_repo_boundaries.py`
- Full desktop regression: `.\.venv\Scripts\python -m pytest`
- Live Win32 indicator + beep smoke check.

## Non-goals

- No LLM rewrite/chat assistant, no account/sync, no new UI runtime/framework, no Android edits.

## Stop

Stop once all planned upgrades, regression tests, independent multi-provider review,
and full desktop pytest suite pass cleanly.
