"""Pick a local accelerator. Prefer a working NVIDIA GPU, then NPU, then CPU."""

from __future__ import annotations

import logging
import os
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

from utterleaf.config import Config
from utterleaf.model_selection import resolve_model_selection

log = logging.getLogger("utterleaf")

# OpenVINO IR repos that run on Intel NPU without a conversion step.
OV_MODELS = {
    "tiny": "OpenVINO/whisper-tiny-fp16-ov",
    "tiny.en": "OpenVINO/whisper-tiny.en-fp16-ov",
    "base": "OpenVINO/whisper-base-fp16-ov",
    "base.en": "OpenVINO/whisper-base.en-fp16-ov",
    "small": "OpenVINO/whisper-small-fp16-ov",
    "small.en": "OpenVINO/whisper-small.en-fp16-ov",
}

NPU_NAME_RE = re.compile(
    r"\bNPU\b|AI Boost|Neural Process|Ryzen AI|\bAMD IPU\b|Hexagon|Copilot\+",
    re.IGNORECASE,
)


@dataclass(frozen=True)
class Accelerator:
    kind: str  # npu | gpu | cpu
    name: str
    backend: str  # openvino | ctranslate2
    ready: bool


def openvino_available() -> bool:
    try:
        import openvino  # noqa: F401
        import openvino_genai  # noqa: F401
    except Exception:
        return False
    return True


def openvino_devices() -> list[str]:
    try:
        import openvino as ov

        return list(ov.Core().available_devices)
    except Exception:
        return []


def ov_model_id(name: str) -> str | None:
    return OV_MODELS.get(name)


_cuda_runtime: bool | None = None
_cuda_dirs_enabled = False

def mark_cuda_unusable() -> None:
    global _cuda_runtime
    _cuda_runtime = False


def nvidia_gpu_label() -> str:
    try:
        result = subprocess.run(
            [
                "nvidia-smi",
                "--query-gpu=name,memory.total",
                "--format=csv,noheader,nounits",
            ],
            capture_output=True,
            text=True,
            check=False,
            timeout=4,
            creationflags=subprocess.CREATE_NO_WINDOW if sys.platform == "win32" else 0,
        )
    except Exception:
        return ""
    if result.returncode != 0 or not result.stdout.strip():
        return ""
    line = result.stdout.strip().splitlines()[0]
    parts = [part.strip() for part in line.split(",")]
    if len(parts) >= 2 and parts[1].isdigit():
        return f"{parts[0]} ({parts[1]} MiB)"
    return parts[0] if parts else ""


def _nvidia_pip_lib_dirs() -> list[Path]:
    dirs: list[Path] = []
    try:
        import importlib.util

        for mod in (
            "nvidia.cublas",
            "nvidia.cudnn",
            "nvidia.cuda_runtime",
            "nvidia.cuda_nvrtc",
            "nvidia.cufft",
            "nvidia.nvjitlink",
        ):
            spec = importlib.util.find_spec(mod)
            if spec is None or not spec.submodule_search_locations:
                continue
            root = Path(next(iter(spec.submodule_search_locations)))
            for child in (root / "bin", root / "lib", root / "lib" / "x64"):
                if child.is_dir():
                    dirs.append(child)
            # Wheels sometimes put DLLs at the package root.
            if any(root.glob("cublas64_*.dll")) or any(root.glob("libcublas.so*")):
                dirs.append(root)
    except Exception:
        log.debug("NVIDIA pip package scan failed", exc_info=True)
    return dirs


def _toolkit_bin_dirs() -> list[Path]:
    dirs: list[Path] = []
    for key in ("CUDA_PATH", "CUDA_PATH_V12_9", "CUDA_PATH_V12_8", "CUDA_PATH_V12_6", "CUDA_PATH_V13_0"):
        raw = os.environ.get(key)
        if raw:
            bin_dir = Path(raw) / "bin"
            if bin_dir.is_dir():
                dirs.append(bin_dir)
    toolkit = Path(r"C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA")
    if toolkit.is_dir():
        for version in sorted(toolkit.iterdir(), reverse=True):
            bin_dir = version / "bin"
            if bin_dir.is_dir():
                dirs.append(bin_dir)
    return dirs


def _linux_toolkit_dirs() -> list[Path]:
    if not sys.platform.startswith("linux"):
        return []
    dirs: list[Path] = []
    for root in (Path("/usr/local"), Path("/opt")):
        for entry in sorted(root.glob("cuda*/lib64")):
            if entry.is_dir():
                dirs.append(entry)
    return dirs


def cuda_library_dirs() -> list[Path]:
    found: list[Path] = []
    seen: set[str] = set()
    for item in _nvidia_pip_lib_dirs() + _toolkit_bin_dirs() + _linux_toolkit_dirs():
        key = str(item.resolve()) if item.exists() else str(item)
        if key not in seen:
            seen.add(key)
            found.append(item)
    return found


def enable_cuda_libs() -> list[Path]:
    """Put cublas/cudnn on PATH so CTranslate2 can load the NVIDIA GPU."""
    global _cuda_dirs_enabled, _cuda_runtime
    dirs = cuda_library_dirs()
    if not dirs:
        return []
    if not _cuda_dirs_enabled:
        prefix = os.pathsep.join(str(path) for path in dirs)
        os.environ["PATH"] = prefix + os.pathsep + os.environ.get("PATH", "")
        if hasattr(os, "add_dll_directory"):
            for path in dirs:
                try:
                    os.add_dll_directory(str(path))
                except OSError:
                    pass
        _cuda_dirs_enabled = True
        _cuda_runtime = None
        log.info("CUDA library dirs: %s", "; ".join(str(path) for path in dirs))
    return dirs


def _preload_linux_cuda() -> bool:
    """Linux dlopen ignores PATH, so the directories found above are useless
    until the sonames are resident. Load every NVIDIA .so by absolute path;
    a resident library satisfies CTranslate2's later dlopen by soname. The
    wheels' $ORIGIN rpath resolves each lib's own dependencies."""
    import ctypes

    loaded_cublas = False
    for directory in cuda_library_dirs():
        for path in sorted(directory.glob("lib*.so*")):
            try:
                ctypes.CDLL(str(path))
            except OSError:
                continue
            if path.name.startswith("libcublas.so"):
                loaded_cublas = True
                log.info("Loaded NVIDIA %s", path.name)
    return loaded_cublas


def _cublas_loadable() -> bool:
    enable_cuda_libs()
    import ctypes

    loader = ctypes.WinDLL if sys.platform == "win32" else ctypes.CDLL
    names = (
        ("cublas64_12.dll", "cublas64_13.dll", "cublas64_11.dll")
        if sys.platform == "win32"
        else ("libcublas.so.12", "libcublas.so.13", "libcublas.so.11")
    )
    for name in names:
        try:
            loader(name)
            log.info("Loaded NVIDIA %s", name)
            return True
        except OSError:
            continue
    if sys.platform == "win32":
        return False
    return _preload_linux_cuda()


def _cuda_missing_hint() -> str:
    """Give runtime setup guidance for this platform and installation type."""
    if sys.platform == "win32":
        return ("NVIDIA hardware detected; GPU runtime is not ready. "
                "Open Settings > Set up NVIDIA GPU for Windows CUDA/cuDNN instructions; "
                "CPU remains available")
    if getattr(sys, "frozen", False):
        return "install the NVIDIA CUDA toolkit and cuDNN for this distro (Arch: sudo pacman -S cuda cudnn), or bundle a build with UTTERLEAF_BUNDLE_CUDA=1"
    return "pip install 'utterleaf[cuda]'"


def linux_distro() -> str:
    """ID from /etc/os-release, falling back to ID_LIKE's first entry."""
    if not sys.platform.startswith("linux"):
        return ""
    try:
        text = Path("/etc/os-release").read_text(encoding="utf-8")
    except OSError:
        return ""
    info: dict[str, str] = {}
    for line in text.splitlines():
        if "=" in line and not line.startswith("#"):
            key, _, value = line.partition("=")
            info[key.strip()] = value.strip().strip('"').lower()
    for key in ("ID", "ID_LIKE"):
        if info.get(key):
            return info[key].split()[0]
    return ""


def cuda_setup_plan() -> list[str]:
    """Approved next step to enable the NVIDIA GPU, for THIS machine and build.

    Source installs use the pip extra; binary releases need the distro CUDA
    toolkit (Linux) or a bundled CUDA build. No system changes are made.
    """
    if cuda_runtime_ok():
        # Loading cuBLAS alone does not prove CTranslate2 can see a device.
        ready = any(item.kind == "gpu" and item.backend == "ctranslate2" and item.ready
                    for item in probe())
        if ready:
            return ["NVIDIA acceleration passed the device and cuBLAS checks.",
                    "With Device set to auto, Utterleaf can select the GPU; "
                    "a successful dictation still needs compatible cuDNN and model loading."]
        return ["NVIDIA libraries were found, but CTranslate2 sees no usable CUDA device.",
                "Check your NVIDIA driver and runtime compatibility, restart Utterleaf, "
                "then run the hardware diagnostic again. CPU remains available."]
    if not nvidia_gpu_label():
        return ["No NVIDIA GPU detected. Utterleaf already runs on CPU — nothing to set up."]

    frozen = bool(getattr(sys, "frozen", False))
    if sys.platform == "win32":
        if not frozen:
            return [
                "This is a source install. Add the CUDA libraries to your environment:",
                '    python -m pip install -e ".[cuda]"',
                "",
                "Use the same Python environment that runs Utterleaf. Restart and check "
                "the hardware diagnostic, then try a dictation to verify GPU operation.",
            ]
        return [
            "Your NVIDIA card is detected, but the optional Windows GPU runtime is not ready.",
            "The standard Windows release runs on CPU without installing NVIDIA math libraries.",
            "For optional GPU use, install CUDA 12.x and cuDNN 9 for CUDA 12, "
            "compatible with this release's CTranslate2 runtime:",
            "  https://developer.nvidia.com/cuda-12-9-0-download-archive",
            "  https://docs.nvidia.com/deeplearning/cudnn/installation/latest/windows.html",
            "Follow NVIDIA's Windows installation instructions, including adding the "
            "CUDA and cuDNN DLL directories to PATH. Keep your NVIDIA driver compatible.",
            "Restart Utterleaf, select Device: auto, and check the hardware diagnostic. "
            "Then try a dictation to verify model loading; detection alone does not prove GPU readiness.",
            "Installing Python packages into a separate Python installation does not update this packaged app.",
        ]

    distro = linux_distro()
    lines = [f"Linux NVIDIA acceleration for this distro ({distro or 'unknown'}):"]
    if distro in ("arch", "manjaro", "endeavouros"):
        lines += [
            "    sudo pacman -S --needed cuda cudnn",
            "",
            "Arch package 'cuda' installs to /opt/cuda, which Utterleaf scans automatically.",
        ]
    elif distro in ("debian", "ubuntu", "linuxmint", "pop"):
        lines += [
            "    sudo apt-get update && sudo apt-get install -y nvidia-cuda-toolkit",
            "",
            "  Ubuntu/Debian split cuDNN into a release-matched package; find it with:",
            "    apt search libcudnn",
        ]
    else:
        lines += [
            "Use NVIDIA's network installer, which installs to /usr/local/cuda:",
            "    https://developer.nvidia.com/cuda-downloads",
        ]
    if frozen:
        lines.append(
            "Bundled CUDA (UTTERLEAF_BUNDLE_CUDA=1 at build time) is the other option."
        )
    lines += [
        "",
        "Afterwards restart Utterleaf and confirm with:  utterleaf --doctor",
    ]
    return lines


def cuda_runtime_ok() -> bool:
    """GPU is usable only if CTranslate2 can load NVIDIA's math libraries."""
    global _cuda_runtime
    if _cuda_runtime is not None:
        return _cuda_runtime
    _cuda_runtime = _cublas_loadable()
    if not _cuda_runtime:
        log.info("NVIDIA GPU present but cublas is not loadable; %s", _cuda_missing_hint())
    return _cuda_runtime


def _windows_npu_names() -> list[str]:
    if sys.platform != "win32":
        return []
    names: list[str] = []
    try:
        import subprocess

        result = subprocess.run(
            [
                "powershell",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-CimInstance Win32_PnPEntity | "
                "Where-Object { $_.Name -match 'NPU|AI Boost|Neural Process|Ryzen AI|AMD IPU|Hexagon|Copilot\\+' } | "
                "Select-Object -ExpandProperty Name",
            ],
            capture_output=True,
            text=True,
            check=False,
            creationflags=subprocess.CREATE_NO_WINDOW,
            timeout=4,
        )
        for line in result.stdout.splitlines():
            line = line.strip()
            if line and NPU_NAME_RE.search(line):
                names.append(line)
    except Exception:
        log.debug("Windows NPU probe failed", exc_info=True)
    return names


def _linux_npu_names() -> list[str]:
    names: list[str] = []
    accel = Path("/sys/class/accel")
    if accel.exists():
        for child in accel.iterdir():
            names.append(f"accel:{child.name}")
    if Path("/dev/accel").exists() and not names:
        names.append("Linux accel device")
    return names


def probe() -> list[Accelerator]:
    found: list[Accelerator] = []
    ov_ready = openvino_available()
    ov_devs = openvino_devices() if ov_ready else []

    npu_names = []
    if "NPU" in ov_devs:
        npu_names.append("OpenVINO NPU")
    npu_names.extend(_windows_npu_names())
    npu_names.extend(_linux_npu_names())
    # de-dupe while keeping order
    seen: set[str] = set()
    unique_npu: list[str] = []
    for name in npu_names:
        if name not in seen:
            seen.add(name)
            unique_npu.append(name)
    if unique_npu:
        found.append(
            Accelerator(
                kind="npu",
                name=", ".join(unique_npu),
                backend="openvino",
                ready=ov_ready,
            )
        )

    enable_cuda_libs()
    cuda_count = 0
    try:
        from ctranslate2 import get_cuda_device_count

        cuda_count = int(get_cuda_device_count())
    except Exception:
        cuda_count = 0
    gpu_label = nvidia_gpu_label()
    if cuda_count > 0 or gpu_label:
        usable = cuda_count > 0 and cuda_runtime_ok()
        if gpu_label:
            label = gpu_label
        else:
            label = f"CUDA ({cuda_count} device{'s' if cuda_count != 1 else ''})"
        if cuda_count > 0 and not usable:
            label += ", CUDA runtime unavailable (libraries missing or disabled after a GPU error)"
        elif cuda_count == 0 and gpu_label:
            label += ", CTranslate2 sees no CUDA device"
            usable = False
        found.append(
            Accelerator(kind="gpu", name=label, backend="ctranslate2", ready=usable)
        )

    ov_gpus = [dev for dev in ov_devs if dev == "GPU" or dev.startswith("GPU.")]
    if ov_gpus:
        found.append(
            Accelerator(
                kind="gpu",
                name=f"OpenVINO {', '.join(ov_gpus)}",
                backend="openvino",
                ready=ov_ready,
            )
        )

    found.append(Accelerator(kind="cpu", name="CPU", backend="ctranslate2", ready=True))
    return found


def pick(cfg: Config, accelerators: list[Accelerator] | None = None) -> Accelerator:
    """Working NVIDIA CUDA first, then NPU, then any other GPU, then CPU."""
    accels = list(accelerators if accelerators is not None else probe())
    wanted = cfg.device.strip().lower()
    if wanted == "cuda":
        wanted = "gpu"

    def first_ready(kind: str) -> Accelerator | None:
        for item in accels:
            if item.kind == kind and item.ready:
                if item.backend == "openvino" and ov_model_id(_model_key(cfg)) is None:
                    log.info(
                        "%s present but no OpenVINO build for model %s; using next device",
                        kind.upper(),
                        cfg.model,
                    )
                    return None
                return item
        return None

    if wanted != "auto":
        match = first_ready(wanted)
        if match is not None:
            return match
        log.warning("Requested device %s is not ready; falling back", wanted)

    # Working NVIDIA CUDA first — a 3090 beats an NPU for Whisper.
    for item in accels:
        if item.ready and item.kind == "gpu" and item.backend == "ctranslate2":
            return item
    for kind in ("npu", "gpu", "cpu"):
        match = first_ready(kind)
        if match is not None:
            return match
    return Accelerator(kind="cpu", name="CPU", backend="ctranslate2", ready=True)


def _model_key(cfg: Config) -> str:
    return resolve_model_selection(cfg.model, cfg.language)


def describe(accels: list[Accelerator], chosen: Accelerator) -> list[str]:
    lines = []
    for item in accels:
        if item.ready:
            status = "ready"
        elif item.kind == "gpu" and item.backend == "ctranslate2":
            status = f"present, {_cuda_missing_hint()}"
        else:
            status = "present, install extra to use (pip install 'utterleaf[npu]')"
        lines.append(f"  {item.kind}: {item.name} via {item.backend} ({status})")
    lines.append(f"picked: {chosen.kind} / {chosen.backend} ({chosen.name})")
    return lines


def generate_diagnostic_report(cfg: Config) -> str:
    """Create a detailed text report of available hardware and current setup."""
    accels = probe()
    chosen = pick(cfg, accels)
    
    lines = [
        "Utterleaf Hardware Diagnostic Report",
        "=================================",
        f"OS: {sys.platform}",
        f"Python: {sys.version.split()[0]}",
        f"Configured Device: {cfg.device}",
        f"Picked Accelerator: {chosen.kind} ({chosen.name}) via {chosen.backend}",
        "",
        "Available Accelerators:",
    ]
    lines.extend(describe(accels, chosen))
    
    lines.append("")
    lines.append("OpenVINO Status:")
    lines.append(f"  Available: {openvino_available()}")
    
    lines.append("")
    lines.append("CUDA Status:")
    lines.append(f"  Runtime OK: {cuda_runtime_ok()}")
    lines.append("  Runtime OK starts with a cuBLAS loading check; a failed GPU attempt also disables it until restart. GPU detection and cuDNN/model loading are separate checks.")
    lines.append(f"  Library Dirs: {', '.join(map(str, cuda_library_dirs()))}")
    if any(item.kind == "gpu" and item.backend == "ctranslate2" and not item.ready for item in accels):
        lines.append("")
        lines.append("NVIDIA setup action (also available in Settings > Set up NVIDIA GPU):")
        lines.extend(f"  {line}" for line in cuda_setup_plan())
    
    return "\n".join(lines)
