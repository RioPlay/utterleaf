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
