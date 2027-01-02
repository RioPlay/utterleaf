# Build an onedir distribution:  pyinstaller packaging/utterleaf.spec
# Output lands in dist/Utterleaf. Models are installed separately after explicit
# approval, so nothing heavy is bundled here. Works on Windows, macOS, and Linux hosts.
#
# Windows defaults to a GUI executable. utterleaf-cli is the explicit diagnostic
# console entry, and utterleafw remains a windowless compatibility entry.
# Platform release workflows archive this same onedir COLLECT. Code signing,
# notarization, installers, and native package formats are separate release gates.

import sys
import os
import importlib.util
from pathlib import Path

from PyInstaller.building.api import EXE, COLLECT, PYZ
from PyInstaller.utils.hooks import (
    collect_data_files,
    collect_dynamic_libs,
    collect_submodules,
    copy_metadata,
)

datas = collect_data_files("faster_whisper")
datas += collect_data_files("onnx_asr")
# Optional speech-end stopping admits only its reviewed wrapper/runtime versions.
datas += copy_metadata("faster-whisper")
datas += copy_metadata("onnx-asr")
datas += copy_metadata("onnxruntime")
datas += collect_data_files("utterleaf", includes=["assets/*.png"])
project_root = Path(SPECPATH).parent
# The readme travels with every build so an extracted download explains itself.
datas.append((str(project_root / "README.md"), "."))

# packaging/stubs holds import-time stand-ins (see stubs/av/__init__.py). It must
# come first so modulegraph resolves `import av` to the stub, never to the real
# PyAV — its bundled GPL FFmpeg is excluded by our distribution policy.
pathex = [str(project_root / "packaging" / "stubs"), str(project_root)]

# Platform-specific backends: pystray and pynput both first-class support
# hidden-importing only what the host OS provides.
if sys.platform == "win32":
    hidden = ["pystray._win32", "pynput.keyboard._win32", "pynput.mouse._win32"]
elif sys.platform == "darwin":
    hidden = ["pystray._darwin", "pynput.keyboard._darwin", "pynput.mouse._darwin"]
else:
    # Bundle every Linux pystray backend so runtime selection follows the host.
    # The appindicator backend (StatusNotifierItem) is what KDE and GNOME-with-
    # AppIndicator-extension actually display; XEmbed is the bare-X11 fallback.
    # PyGObject and the AyatanaAppIndicator3 typelib must be installed on this
    # build host for the SNI backend to bundle; otherwise the frozen app quietly
    # falls back to the X11 tray, which Wayland sessions do not display.
    hidden = [
        "pystray._appindicator",
        "pystray._gtk",
        "pystray._xorg",
        "pynput.keyboard._xorg",
        "pynput.mouse._xorg",
    ]

# Pillow's native Tk bridge imports this helper from C, outside modulegraph's
# Python import analysis. Settings now displays PNG artwork through ImageTk.
hidden += ["PIL._tkinter_finder", "PIL._imagingtk"]
hidden += collect_submodules("onnx_asr")

# Optional accelerated edition. DLLs must retain their package layout so the
# runtime's NVIDIA discovery can find them. The default stays a small CPU build.
binaries = []
if sys.platform == "win32":
    # Explicit inputs take precedence over dependency DLLs found on PATH, which
    # can otherwise select an unrelated JDK's runtime. Notices still verify hashes.
    for name in ("vcruntime140.dll", "vcruntime140_1.dll"):
        runtime_dll = Path(sys.base_prefix) / name
        if not runtime_dll.is_file():
            raise RuntimeError(f"Required Python runtime DLL is missing: {runtime_dll}")
        binaries.append((str(runtime_dll), "."))
if os.environ.get("UTTERLEAF_BUNDLE_CUDA") == "1":
    for package in ("nvidia.cublas", "nvidia.cudnn", "nvidia.cuda_runtime", "nvidia.cuda_nvrtc"):
        if importlib.util.find_spec(package) is None:
            raise RuntimeError(f"Install the CUDA extras before bundling: {package} is missing")
        hidden.append(package)
        binaries.extend(collect_dynamic_libs(package))

a = Analysis(
    [str(project_root / "utterleaf" / "__main__.py")],
    pathex=pathex,
    binaries=binaries,
    datas=datas,
    hiddenimports=hidden,
    hookspath=[str(project_root / "packaging" / "hooks")],
    runtime_hooks=[],
    excludes=["matplotlib", "scipy", "pandas", "IPython", "pytest"],
    noarchive=False,
)

# sounddevice's platform-neutral wheel contains both Windows PortAudio variants
# even on macOS. Utterleaf does not use the ASIO build on any supported host, so
# omit the foreign DLL from both possible collection groups everywhere.
a.binaries = [item for item in a.binaries if not item[0].lower().endswith("-asio.dll")]
a.datas = [item for item in a.datas if not item[0].lower().endswith("-asio.dll")]

pyz = PYZ(a.pure)

# Windows exe icon; other platforms ignore it in the current onedir archives.
app_icon = str(project_root / "packaging" / "utterleaf.ico") if sys.platform == "win32" else None

exes = [
    EXE(
        pyz,
        a.scripts,
        [],
        name="utterleaf",
        console=sys.platform != "win32",
        exclude_binaries=True,
        icon=app_icon,
    )
]
if sys.platform == "win32":
    exes.append(
        EXE(pyz, a.scripts, [], name="utterleaf-cli", console=True, exclude_binaries=True,
            icon=app_icon)
    )
    # Only Windows ships the separate windowless compatibility entry.
    exes.append(
        EXE(
            pyz,
            a.scripts,
            [],
            name="utterleafw",
            console=False,
            exclude_binaries=True,
            icon=app_icon,
        )
    )

COLLECT(
    *exes,
    a.binaries,
    a.datas,
    name="Utterleaf",
)
