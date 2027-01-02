# Signed Rust desktop release

## First gate

Verify the shared Parakeet engine, WAV parser, preferences and cleanup on
Windows x64, macOS arm64 and Linux x64 using native GitHub runners. Use the
existing Windows desktop behavior as the regression baseline. The macOS and
Linux CLI probes load a pinned ONNX Runtime and must also fail when it is
missing. This gate is a developer build, without desktop artifacts to release.

## Desktop acceptance

Each GUI build needs explicit microphone permission, a start/stop path,
visible recording state, cancellation, local transcription and safe delivery.
Verify hotkey behavior and delivery in real target editors. Specify session
support for Linux separately for X11 and Wayland. Keep model downloads
explicit and review runtime provenance and licenses before packaging.

## Signing and publication

- Windows x64: use a public-trust Authenticode identity, timestamp both
  executables and verify publisher and signature before packaging. The
  verified unsigned preview remains available as its Actions artifact.
- macOS arm64: use Developer ID Application signing, hardened runtime,
  notarization and stapling. Verify Gatekeeper approval of the extracted app.
- Linux x64: verify a Sigstore bundle against the release workflow identity
  and trusted issuer for the distributed archive. Package-manager signatures
  are a separate gate if distribution later moves to system repositories.

Start with the same architectures as the existing desktop distributions.
A final release requires all advertised archives to pass native runtime and
signature checks from one versioned source revision. Signing accounts,
identity validation and required access are prerequisites. Keep credentials
out of commits, artifacts and logs.

## Apple Silicon developer milestone

Build a local hold-to-dictate menu bar app in `desktop-rs`. Keep the
release-only controller independent of the Mac capture, shortcut, permission
and insertion code. Keep Windows behavior intact. Only verified local model
bytes enter the Mac engine. No ambient input, automatic clipboard writes,
downloads, live typing, settings window or publication.

The acceptance check is one complete sentence in TextEdit with the last word
intact. Switching apps must leave both editors untouched and the take
available for Copy. Also check permission denial, missing files, cancellation,
expiry and Quit using the [Mac instructions](../../../desktop-rs/README.md#apple-silicon-menu-bar-app-developer-build).
Check that rapid re-press continues the take, sleep and session switching
leave partial words for manual copy, and an editor without range readback
offers recovery even when its write reports success. Inject a stalled decode
and an error in the controller tests to check the 60-second timeout, bounded
shutdown and two-minute audio retry window.

Stop at an ad-hoc signed developer artifact and keep native results pending
until the checks run on Apple Silicon.

From `desktop-rs`, use the working stable toolchain for these checks.

```text
cargo check --offline --locked --all-targets
cargo clippy --offline --locked --all-targets
cargo test --offline --locked --lib -- app::tests streaming::tests inject::tests hotkey::tests ort:: audio:: config:: dictation::
cargo check --offline --locked --all-targets --target aarch64-apple-darwin
cargo clippy --offline --locked --all-targets --target aarch64-apple-darwin
cargo build --offline --locked --lib --target aarch64-apple-darwin
```

The macOS portable-engine job runs library tests, links the app and stages
the signed bundle with the verified runtime. CI and hardware results are
separate gates. No Linux backend is included in this milestone.
