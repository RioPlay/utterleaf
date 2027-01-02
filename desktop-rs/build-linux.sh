#!/bin/bash
# Build the portable Linux x64 folder. The wheel is a local, hash-pinned copy of
# ONNX Runtime 1.28.0 (URL in .github/workflows/rust-portable-engine.yml).
set -euo pipefail
cd "$(dirname "$0")"
if [[ "$(uname -s)" != Linux || "$(uname -m)" != x86_64 || $# -ne 1 ]]; then
    echo "Usage on Linux x64: bash build-linux.sh <onnxruntime-wheel>" >&2
    exit 2
fi
out=target/Utterleaf-linux-x64
if [[ -e "$out" || -L "$out" ]]; then
    echo "Move $out aside before rebuilding." >&2
    exit 1
fi
mkdir -p target
stage=$(mktemp -d target/linux.XXXXXXXX)
trap 'rm -rf "$stage"' EXIT
# Verify and extract the same private copy, even if the input changes.
cat < "$1" > "$stage/runtime.zip"
expected=6afdc83f1317c136e92fc29f5ee9f058de59d87c0b22cee3fdbfbaa0ccc2098a
actual=$(sha256sum < "$stage/runtime.zip")
if [[ "${actual%% *}" != "$expected" ]]; then
    echo "Expected the pinned ONNX Runtime 1.28.0 Linux x64 wheel." >&2
    exit 1
fi
cargo build --offline --locked --release --bins --features linux-settings
app="$stage/Utterleaf"
mkdir -p "$app/licenses/onnxruntime"
cp target/release/utterleaf-rs "$app/utterleaf"
cp target/release/utterleaf-rs-cli "$app/utterleaf-cli"
cp target/release/utterleaf-settings "$app/utterleaf-settings"
cp ../LICENSE ../NOTICE "$app/"
cp ../utterleaf/assets/utterling-default.png "$app/utterleaf.png"
unzip -p "$stage/runtime.zip" onnxruntime/capi/libonnxruntime.so.1.28.0 > "$app/libonnxruntime.so"
for file in LICENSE ThirdPartyNotices.txt Privacy.md; do
    unzip -p "$stage/runtime.zip" "onnxruntime/$file" > "$app/licenses/onnxruntime/$file"
done
"$app/utterleaf-cli" --doctor | grep -Fx 'ONNX Runtime 1.28.0'
mv "$app" "$out"
echo "Built $out"
