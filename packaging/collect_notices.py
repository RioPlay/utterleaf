"""Collect third-party license texts into dist/Utterleaf and write THIRD-PARTY-NOTICES.md.

Runs after PyInstaller (packaging/build.ps1 calls it). PACKAGES is the curated
runtime closure: pyproject deps plus their transitive deps. Keep it in sync when
dependencies change — a missing dist-info fails the build on purpose.

PyAV/FFmpeg is deliberately absent: the wheel ships a GPL FFmpeg build, so
packaging/stubs/av replaces it and no FFmpeg code is distributed.
"""

from __future__ import annotations

import email
import hashlib
import json
import platform
import shutil
import subprocess
import sys
import sysconfig
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DIST = ROOT / "dist" / "Utterleaf"


def site_packages() -> Path | None:
    """Use the interpreter that built the package, including a reused venv."""
    selected = sysconfig.get_path("purelib")
    path = Path(selected) if selected else None
    return path if path is not None and path.is_dir() else None


SITE = site_packages()

# dist-info names for everything the frozen app ships. The notice column adds
# context the license files themselves don't have (LGPL source offers, bundles).
PACKAGES: list[tuple[str, str]] = [
    ("faster_whisper", "Includes the Silero VAD model; see the separate Silero entry."),
    ("onnx_asr", "MIT. Local ONNX speech runtime (Parakeet TDT v2/v3); model weights download separately."),
    ("ctranslate2", "Native dependencies retain their own terms; see the component notices and provenance."),
    ("tokenizers", "Includes retained license texts for the reviewed native Rust dependency closure."),
    ("onnxruntime", "Includes the exact wheel's retained third-party notices."),
    ("numpy", ""),
    ("pillow", ""),
    ("sounddevice", "The unused Windows ASIO binary is excluded on every host; the retained sounddevice license tree documents bundled code."),
    ("cffi", ""),
    ("pycparser", ""),
    ("pynput", "LGPLv3. Corresponding source: https://github.com/moses-palmer/pynput"),
    ("pystray", "LGPLv3. Corresponding source: https://github.com/moses-palmer/pystray"),
    ("pyperclip", ""),
    ("websockets", "Local OBS control transport; BSD-3-Clause."),
    ("pywin32_ctypes", ""),
    ("six", ""),
    ("huggingface_hub", ""),
    ("hf_xet", ""),
    ("httpx", ""),
    ("httpcore", ""),
    ("h11", ""),
    ("anyio", ""),
    ("idna", ""),
    ("certifi", ""),
    ("fsspec", ""),
    ("filelock", ""),
    ("packaging", ""),
    ("pyyaml", ""),
    ("tqdm", ""),
    ("colorama", ""),
    ("typing_extensions", ""),
    ("protobuf", ""),
    ("flatbuffers", ""),
    ("pygments", ""),
    ("click", ""),
]

NVIDIA_PACKAGES = [
    "nvidia_cublas_cu12",
    "nvidia_cudnn_cu12",
    "nvidia_cuda_runtime_cu12",
    "nvidia_cuda_nvrtc_cu12",
]

HEADER = """\
Utterleaf — third-party notices

Utterleaf is licensed under the Apache License, Version 2.0 (see LICENSE and
NOTICE). It bundles the packages below; each entry's license text ships next
to this file under licenses/<package>/.

Windows runtime license texts and reviewed component provenance ship under
licenses/ alongside the package notices. The bundled Tcl/Tk runtime includes
its full license.terms under _internal/_tk_data/.

PyAV/FFmpeg: not bundled. PyAV's official wheel carries a GPL build of FFmpeg
(libx264/libx265). Distributing it would put the combined work under GPL
obligations; this project is Apache-2.0 and deliberately chooses not to
accept those terms — a distribution policy, not a claim that permissive
licenses cannot be combined with GPL. Utterleaf feeds microphone audio to
faster-whisper as raw PCM. Packaged file transcription decodes integer PCM WAV
using Python's standard library and the existing NumPy resampler. Other media
formats use an explicitly selected external FFmpeg executable. The frozen build
replaces PyAV with an import-only stub (packaging/stubs/av). No FFmpeg code is
distributed.

"""


def metadata(dist_info: Path) -> email.message.Message:
    with open(dist_info / "METADATA", encoding="utf-8") as fh:
        return email.message_from_file(fh)


def find_dist_info(name: str) -> Path | None:
    if SITE is None:
        return None
    matches = sorted(SITE.glob(f"{name}-*.dist-info"))
    if not matches:
        if sys.platform == "win32":
            raise SystemExit(f"collect_notices: {name} not found in {SITE} — update PACKAGES")
        # macOS/Linux dependency closures legitimately omit Windows-only or
        # conditional packages (pywin32_ctypes, colorama, ...); skip them.
        print(f"collect_notices: {name} not bundled on {sys.platform}; skipping its notice")
        return None
    return matches[-1]


def copy_license_files(dist_info: Path, meta: email.message.Message, out_dir: Path) -> None:
    copied = False
    # PEP 639 wheels keep every license under <dist-info>/licenses/ — take the
    # whole tree so bundled-library licenses (numpy's lapack_lite, svml, ...) ship too.
    tree = dist_info / "licenses"
    if tree.is_dir():
        for src in tree.rglob("*"):
            if src.is_file():
                dest = out_dir / src.relative_to(tree)
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(src, dest)
                copied = True
    for entry in meta.get_all("License-File") or []:
        for base in (tree, dist_info, SITE):
            src = base / entry
            if src.exists():
                dest = out_dir / src.relative_to(base)
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(src, dest)
                copied = True
                break
        else:
            raise SystemExit(f"collect_notices: {dist_info.name} lists missing license file {entry}")
    if copied:
        return
    # A license expression is not a substitute for the actual terms. Older
    # wheels need a version-specific, locally reviewed upstream text.
    name = (meta.get("Name") or "").lower().replace("-", "_")
    version = meta.get("Version")
    entry = reviewed_package_entry(name, version)
    if entry is None:
        raise SystemExit(f"collect_notices: full license text unavailable for {name} {meta.get('Version')}")
    verify_reviewed_package_payload(entry)
    copy_reviewed_notice_files(entry, out_dir)


def runtime_notice_manifest() -> dict:
    """Local reviewed inputs only; packaging never fetches license material."""
    path = ROOT / "packaging" / "notices" / "runtime-manifest.json"
    return json.loads(path.read_text(encoding="utf-8"))


def reviewed_package_entry(name: str, version: str | None) -> dict | None:
    """Select only a notice review admitted for this version and native target."""
    manifest = runtime_notice_manifest()
    entry = manifest["packages"].get(name)
    if entry is not None and entry["version"] == version:
        targets = entry.get("targets")
        if targets is None or _notice_target() in targets:
            return entry
    return (manifest.get("package_variants", {})
            .get(name, {})
            .get(version, {})
            .get(_notice_target()))


def _notice_target() -> str:
    """Return the reviewed native-wheel target, rejecting unknown architectures."""
    machine = platform.machine().lower()
    if machine in {"amd64", "x86_64"}:
        machine = "x86_64"
    elif machine in {"aarch64", "arm64"}:
        machine = "arm64"
    return f"{sys.platform}:{machine}"


def verify_reviewed_package_payload(entry: dict) -> None:
    """Bind a platform notice review to its installed and packaged native files."""
    target_reviews = entry.get("payload_reviews")
    review = target_reviews.get(_notice_target()) if target_reviews is not None else entry.get("payload_review")
    if review is None:
        if target_reviews is not None:
            raise SystemExit("collect_notices: native payload target has no completed review")
        return
    if SITE is None:
        raise SystemExit("collect_notices: site-packages unavailable for native payload review")
    for relative, expected in review.get("source_files", {}).items():
        source = SITE / relative
        if not source.is_file() or hashlib.sha256(source.read_bytes()).hexdigest() != expected:
            raise SystemExit(f"collect_notices: unreviewed package native payload: {relative}")

    expected = set(review.get("packaged_native_files", []))
    actual = set()
    for relative_root in review.get("packaged_roots", []):
        root = DIST / "_internal" / relative_root
        if not root.is_dir():
            continue
        for path in root.rglob("*"):
            if path.is_file() and _is_native_library(path.name):
                actual.add(path.relative_to(DIST / "_internal").as_posix())
    if actual != expected:
        raise SystemExit("collect_notices: packaged native payload does not match its reviewed inventory")


def _is_native_library(name: str) -> bool:
    lower = name.lower()
    return (lower.endswith((".dll", ".dylib", ".pyd", ".so"))
            or ".so." in lower)


def verify_windows_signed_payloads(entry: dict) -> None:
    """Require every host-varying Microsoft runtime DLL to have a valid signature."""
    relatives = entry.get("signed_payloads", [])
    if not relatives:
        return
    policy = entry.get("signature_policy", {})
    allowed_subjects = set(policy.get("subjects", []))
    if not allowed_subjects:
        raise SystemExit("collect_notices: signed runtime payload has no signer policy")
    paths = [DIST / "_internal" / relative for relative in relatives]
    if any(not path.is_file() for path in paths):
        raise SystemExit("collect_notices: signed Windows runtime payload is missing")
    script = """
$ErrorActionPreference = 'Stop'
$paths = [Console]::In.ReadToEnd() | ConvertFrom-Json
$items = foreach ($path in $paths) {
    $signature = Get-AuthenticodeSignature -LiteralPath $path
    [pscustomobject]@{
        name = [IO.Path]::GetFileName($path)
        status = [string]$signature.Status
        subject = [string]$signature.SignerCertificate.Subject
    }
}
$items | ConvertTo-Json -Compress
"""
    powershell = shutil.which("pwsh.exe") or "powershell.exe"
    try:
        result = subprocess.run(
            [powershell, "-NoProfile", "-NonInteractive", "-Command", script],
            input=json.dumps([str(path) for path in paths]),
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
        )
    except (OSError, subprocess.TimeoutExpired):
        raise SystemExit("collect_notices: Microsoft runtime signature review failed") from None
    try:
        inspected = json.loads(result.stdout) if result.returncode == 0 else []
    except json.JSONDecodeError:
        inspected = []
    if isinstance(inspected, dict):
        inspected = [inspected]
    expected_names = {path.name.casefold() for path in paths}
    actual_names = {str(item.get("name", "")).casefold() for item in inspected}
    valid = (
        actual_names == expected_names
        and all(item.get("status") == "Valid" for item in inspected)
        and all(str(item.get("subject", "")) in allowed_subjects for item in inspected)
    )
    if not valid:
        raise SystemExit("collect_notices: Microsoft runtime signature review failed")


def copy_reviewed_notice_files(entry: dict, out_dir: Path) -> None:
    """Keep complete texts and their upstream provenance together."""
    if entry.get("review_status") != "complete":
        raise SystemExit("collect_notices: component notice review is incomplete")
    if not entry["files"]:
        raise SystemExit("collect_notices: reviewed component has no notice files")
    for item in entry["files"]:
        source_root = item.get("source_root", "notices")
        if source_root not in {"notices", "site"}:
            raise SystemExit("collect_notices: unknown reviewed notice source")
        base = SITE if source_root == "site" else ROOT / "packaging" / "notices"
        source = base / item["path"]
        if not source.is_file() or hashlib.sha256(source.read_bytes()).hexdigest() != item["sha256"]:
            raise SystemExit(f"collect_notices: missing or changed reviewed notice: {item['path']}")
        destination = out_dir / item["destination"]
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, destination)
    (out_dir / "PROVENANCE.json").write_text(
        json.dumps(entry, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )


def copy_windows_runtime_notices(licenses_dir: Path) -> list[tuple[str, str, str, str]]:
    """Bind supplemental notices to the inspected Windows native payloads."""
    if sys.platform != "win32":
        return []
    manifest = runtime_notice_manifest()
    if manifest.get("windows_review_status") != "complete":
        raise SystemExit("collect_notices: Windows native notice review is incomplete")
    actual_python = ".".join(str(part) for part in sys.version_info[:3])
    if actual_python != manifest["python_version"]:
        raise SystemExit("collect_notices: Windows Python runtime version requires a new notice review")
    declared_root_dlls = set()
    mismatched_payloads = []
    for entry in manifest["windows_runtime"].values():
        for relative, expected in entry["payloads"].items():
            payload = DIST / "_internal" / relative
            expected_hashes = expected if isinstance(expected, list) else [expected]
            actual = hashlib.sha256(payload.read_bytes()).hexdigest() if payload.is_file() else "missing"
            if actual not in expected_hashes:
                mismatched_payloads.append(f"{relative}={actual}")
            normalized = relative.replace("\\", "/")
            if "/" not in normalized and normalized.lower().endswith(".dll"):
                declared_root_dlls.add(normalized.casefold())
        verify_windows_signed_payloads(entry)
        declared_root_dlls.update(
            relative.replace("\\", "/").casefold()
            for relative in entry.get("signed_payloads", [])
            if "/" not in relative.replace("\\", "/") and relative.lower().endswith(".dll")
        )
    if mismatched_payloads:
        raise SystemExit(
            "collect_notices: unreviewed Windows runtime payload(s): "
            + ", ".join(mismatched_payloads)
        )
    actual_root_dlls = {
        path.name.casefold()
        for path in (DIST / "_internal").glob("*.dll")
        if path.is_file()
    }
    if unexpected := sorted(actual_root_dlls - declared_root_dlls):
        raise SystemExit(
            "collect_notices: unreviewed Windows runtime payload(s): " + ", ".join(unexpected)
        )
    rows = []
    for key, entry in manifest["windows_runtime"].items():
        copy_reviewed_notice_files(entry, licenses_dir / key)
        rows.append((entry["name"], entry["version"], entry["license"],
                     f"Reviewed native component; full texts and provenance: licenses/{key}/."))
    return rows


def license_expression(meta: email.message.Message) -> str:
    if declared := meta.get("License-Expression") or meta.get("License"):
        return declared
    for classifier in meta.get_all("Classifier") or []:
        if classifier.startswith("License :: OSI Approved ::"):
            return classifier.rsplit("::", 1)[-1].strip()
    return "unknown"


def verify_media_policy(directory: Path) -> None:
    """Fail packaging if the excluded FFmpeg/PyAV native libraries leaked in."""
    prefixes = ("avcodec", "avformat", "avdevice", "avfilter", "avutil", "swscale", "swresample", "ffmpeg", "ffprobe")
    for path in directory.rglob("*"):
        if not path.is_file():
            continue
        name = path.name.lower().removeprefix("lib")
        if name.startswith("portaudio") and name.endswith("-asio.dll"):
            raise SystemExit(f"Excluded ASIO library found in packaged output: {path}")
        if name.startswith(prefixes) and any(part in name for part in (".dll", ".so", ".dylib", ".exe")):
            raise SystemExit(f"Excluded media library found in packaged output: {path}")


def copy_vad_notices(licenses_dir: Path) -> tuple[str, str, str, str]:
    """Verify the actual bundled VAD and retain upstream/model/runtime notices.

    Wheel metadata alone omits the Silero copyright and ONNX Runtime's bundled
    third-party notices in the inspected versions. Unknown model bytes need a
    fresh resource review before a new binary is distributed.
    """
    for package, expected in (("faster_whisper", "1.2.1"), ("onnxruntime", "1.28.0")):
        source_info = find_dist_info(package)
        bundled = list((DIST / "_internal").glob(f"{package}-*.dist-info"))
        if (source_info is None or metadata(source_info).get("Version") != expected
                or len(bundled) != 1 or metadata(bundled[0]).get("Version") != expected):
            raise SystemExit(f"collect_notices: unreviewed {package} version; review the VAD wrapper/runtime before distributing")
    model = DIST / "_internal" / "faster_whisper" / "assets" / "silero_vad_v6.onnx"
    approved = "4cbf549b8326f60f80f2536d9eefeb450a9abe83365a098031c89719f1be17d2"
    if (not model.is_file() or model.stat().st_size != 1245151
            or hashlib.sha256(model.read_bytes()).hexdigest() != approved):
        raise SystemExit("collect_notices: bundled Silero identity is unreviewed; review the resource before distributing")
    sources = [
        (ROOT / "packaging" / "notices" / "silero-vad-LICENSE.txt", "silero_vad", "LICENSE.txt"),
    ]
    for source, package, filename in sources:
        if not source.is_file():
            raise SystemExit(f"collect_notices: required VAD/runtime notice missing: {source.name}")
        destination = licenses_dir / package / filename
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, destination)
    runtime_entry = reviewed_package_entry("onnxruntime", "1.28.0")
    if runtime_entry is None:
        raise SystemExit("collect_notices: ONNX Runtime target has no completed notice review")
    verify_reviewed_package_payload(runtime_entry)
    copy_reviewed_notice_files(runtime_entry, licenses_dir / "onnxruntime")
    note = ("Reviewed faster-whisper 1.2.1 sequence export, 1245151 bytes; SHA-256 " + approved
            + ". Origin: https://github.com/SYSTRAN/faster-whisper/tree/65882eee9f5cdbeeb2d877f1131d48cf241b327d"
            + "; upstream model: https://github.com/snakers4/silero-vad/tree/v6.0"
            + ". Full Silero notice: licenses/silero_vad/LICENSE.txt.")
    return ("Silero VAD", "6.0 (faster-whisper export)", "MIT", note)


def main() -> int:
    if SITE is None:
        raise SystemExit("collect_notices: the selected Python interpreter has no site-packages directory")
    if not DIST.exists():
        raise SystemExit(f"collect_notices: {DIST} does not exist — run the build first")
    verify_media_policy(DIST)
    shutil.copy2(ROOT / "LICENSE", DIST / "LICENSE")
    shutil.copy2(ROOT / "NOTICE", DIST / "NOTICE")
    licenses_dir = DIST / "licenses"
    if licenses_dir.exists():
        shutil.rmtree(licenses_dir)
    rows = []
    names = [name for name, _ in PACKAGES]
    notes = dict(PACKAGES)
    if (DIST / "_internal" / "nvidia").exists():
        names.extend(NVIDIA_PACKAGES)
        for name in NVIDIA_PACKAGES:
            notes[name] = "NVIDIA proprietary; redistributable with the application per its EULA."
    for name in names:
        dist_info = find_dist_info(name)
        if dist_info is None:
            continue
        meta = metadata(dist_info)
        expression = license_expression(meta)
        copy_license_files(dist_info, meta, licenses_dir / name)
        rows.append((meta.get("Name") or name, meta.get("Version") or "?", expression, notes[name]))
    rows.append(copy_vad_notices(licenses_dir))
    rows.extend(copy_windows_runtime_notices(licenses_dir))
    lines = [HEADER]
    for pkg, version, expression, note in sorted(rows, key=lambda r: r[0].lower()):
        lines.append(f"* {pkg} {version} — {expression}")
        if note:
            lines.append(f"  {note}")
    lines.append("")
    (DIST / "THIRD-PARTY-NOTICES.md").write_text("\n".join(lines), encoding="utf-8")
    print(f"Notices for {len(rows)} packages -> {licenses_dir}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
