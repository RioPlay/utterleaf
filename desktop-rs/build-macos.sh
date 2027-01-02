#!/bin/bash
# Run with bash on Apple Silicon. The optional wheel is local and hash-pinned.
set -euo pipefail
cd "$(dirname "$0")"
if [[ "$(uname -s)" != Darwin || "$(uname -m)" != arm64 || $# -gt 1 ]]; then
    echo "Usage on Apple Silicon: bash build-macos.sh [onnxruntime-wheel]" >&2
    exit 2
fi
out=target/Utterleaf.app
if [[ -e "$out" || -L "$out" ]]; then
    echo "Move $out aside before rebuilding." >&2
    exit 1
fi
mkdir -p target
stage=$(mktemp -d target/mac.XXXXXXXX)
trap 'rm -rf "$stage"' EXIT
if [[ $# -eq 1 ]]; then
    # Verify and extract the same private copy, even if the input changes.
    cat < "$1" > "$stage/runtime.zip"
    expected=8adff67a3f28257b37cfe945a7e952e4122666aa8c91a0380862e9fd4c2ed19f
    actual=$(shasum -a 256 < "$stage/runtime.zip")
    if [[ "${actual%% *}" != "$expected" ]]; then
        echo "Expected the pinned ONNX Runtime 1.28.0 macOS arm64 wheel." >&2
        exit 1
    fi
fi
export MACOSX_DEPLOYMENT_TARGET=14.0
cargo build --offline --locked --release --bin utterleaf-rs --target aarch64-apple-darwin --target-dir target
app="$stage/Utterleaf.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
cp target/aarch64-apple-darwin/release/utterleaf-rs "$contents/MacOS/Utterleaf"
cp ../LICENSE ../NOTICE "$contents/Resources/"
if [[ $# -eq 1 ]]; then
    mkdir -p "$contents/Frameworks" "$contents/Resources/onnxruntime"
    lib="$contents/Frameworks/libonnxruntime.dylib"
    unzip -p "$stage/runtime.zip" onnxruntime/capi/libonnxruntime.1.28.0.dylib > "$lib"
    for file in LICENSE ThirdPartyNotices.txt Privacy.md; do
        unzip -p "$stage/runtime.zip" "onnxruntime/$file" > "$contents/Resources/onnxruntime/$file"
    done
    codesign --force --sign - --timestamp=none "$lib"
fi
version=$(sed -n 's/^version = "\([0-9.]*\)"$/\1/p' Cargo.toml)
[[ -n "$version" ]]
cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>org.utterleaf.desktop.rust</string>
    <key>CFBundleName</key><string>Utterleaf</string>
    <key>CFBundleExecutable</key><string>Utterleaf</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <key>LSUIElement</key><true/>
    <key>NSMicrophoneUsageDescription</key>
    <string>Utterleaf uses your microphone for local dictation while you hold Control-Shift-Space and briefly after release.</string>
</dict>
</plist>
PLIST
plutil -lint "$contents/Info.plist"
codesign --force --sign - --timestamp=none "$app"
codesign --verify --deep --strict "$app"
mv "$app" "$out"
echo "Built $out"
