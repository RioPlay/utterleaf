# Desktop privacy/safety audit remediation (0.5.0)

Audit of 11 desktop modules (`__init__`, `audio`, `audio_owner`, `config`,
`edit_target`, `inject`, `models`, `obs_pairing_store`, `transcribe`,
`windows_clipboard`, `windows_peer_identity`) against the `AGENTS.md`
invariants and ordinary correctness: untrusted-input handling, fail-closed
behavior, atomic file replacement, resource release, silent failures.
Audited copy was SHA-256 verified byte-identical to this worktree at HEAD
`e74be96`.

Shipped as commit `bd3a508` on `feat/desktop-voice-overhaul` (no PR filed).

## Fixed

| # | Sev | Finding | Fix |
| --- | --- | --- | --- |
| F1 | Med | `ensure_ct2` accepted unsanitized model names; a hand-edited `config.toml` could point the CT2 cache outside `models_dir()` and load weights from there | Whitelist identifier (`^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`) at `ensure_ct2` entry; static `ValueError` that never echoes the config value, mirroring `ensure_onnx` |
| F2 | Med | `config.load()` raised on malformed/non-UTF-8 `config.toml`; every launch bricked with no self-recovery | Quarantine to `config.toml.corrupt-<stamp>` (data preserved), log a static warning, start from defaults; next Settings save replaces atomically |
| F3 | Low | `GetForegroundWindow` read with default 32-bit `c_int` restype; HWNDs above 2^31 truncate and can collide, weakening the wrong-app paste guard | `restype = c_void_p`, `argtypes = []` at both call sites (`foreground_id`, `_windows_foreground`) |
| F4 | Low | `ct2_ready` counted 0-byte/truncated `model.bin` as ready, unlike `onnx_ready`; corrupt downloads surfaced as opaque crashes at first dictation | Require non-empty `model.bin` and `config.json`, matching `onnx_ready` |
| F5 | Low | `transcribe_stream` forwarded raw `cfg.language`; live drafts and final decodes could disagree on language | Use `_requested_language(cfg)` like every other decode path |
| F6 | Low | `min_seconds`/`max_seconds` accepted any TOML type unconditionally | Require finite, non-negative, non-bool numbers; invalid values fail closed to defaults like `speech_end_pause_seconds` |

Each fix has a regression test with a positive and a negative control.

## Deferred (no concrete trigger in-repo today)

- `_temporary_hub_online` can leave `HF_HUB_OFFLINE` stale-False on
  `ensure_ct2`/`ensure_onnx` raise paths; no consumer performs a hub operation
  after such a failure.
- `resample_audio` output count is unbounded, but `CaptureStore` bounds rates
  to [8000, 192000] and `sd.InputStream` rejects absurd rates first.
- `Recorder.start` can leave a stream open if `CaptureStore` raises for an
  out-of-range rate; host-layer cleanup behavior was outside the audit copy.
- Non-Windows `_restore_owned` clipboard race is an acknowledged limitation
  (docstring: "None means the platform has no supported identity check").

Revisit only if a consumer or trigger appears; adding machinery for them now
cuts against the YAGNI preference in `AGENTS.md`.

## Verification

- Targeted suites (`test_models`, `test_config`, `test_inject`,
  `test_transcribe`): 72 passed; 14 new/parameterized cases confirmed running
  by name.
- Affected neighbors (`test_privacy`, `test_repo_boundaries`,
  `test_app_readiness`, `test_model_inventory`,
  `test_settings_model_inventory`, `test_onnx_engine`): 123 passed.
- Full desktop suite: 2220 passed, 16 skipped, 519 UI tests deselected by
  conftest.
