"""App-owned model cache with explicit installation and offline reuse."""

from __future__ import annotations

from contextlib import contextmanager
import json
import logging
import os
from pathlib import Path
import re
import sys

from utterleaf.config import models_dir
from utterleaf.offline import stay_offline

log = logging.getLogger("utterleaf")

# Plain model names only (``tiny.en``, ``large-v3``): no path separators, no
# leading dot, bounded length. Hand-edited configs must never turn a model
# identifier into a path outside the app-owned cache.
_CT2_NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}")


def hub_cache() -> Path:
    return models_dir() / "hub"


ONNX_REPOS: dict[str, tuple[str, str]] = {
    # model_name -> (onnx_asr_model_id, huggingface_repo)
    # Weights are NVIDIA Parakeet TDT 0.6B v2 / v3 (CC-BY-4.0) exported to ONNX.
    "parakeet-v2": ("nemo-parakeet-tdt-0.6b-v2", "istupakov/parakeet-tdt-0.6b-v2-onnx"),
    "parakeet-v3": ("nemo-parakeet-tdt-0.6b-v3", "istupakov/parakeet-tdt-0.6b-v3-onnx"),
}
# Pin to the export revision verified with onnx-asr 0.13.x. Later main re-exports
# changed the int8 encoder format and return empty/garbled output under onnx-asr 0.13.
ONNX_REVISION = "onnx-asr-v0.13"
ONNX_REQUIRED_FILES = (
    "config.json",
    "encoder-model.int8.onnx",
    "decoder_joint-model.int8.onnx",
    "vocab.txt",
    "nemo128.onnx",
)


@contextmanager
def _temporary_hub_online():
    """Temporarily lift process-wide HF offline flags for an explicit allow_network download."""
    saved_env = {k: os.environ.pop(k, None) for k in ("HF_HUB_OFFLINE", "TRANSFORMERS_OFFLINE")}
    constants = sys.modules.get("huggingface_hub.constants")
    saved_const = getattr(constants, "HF_HUB_OFFLINE", None) if constants is not None else None
    if constants is not None and hasattr(constants, "HF_HUB_OFFLINE"):
        constants.HF_HUB_OFFLINE = False
    try:
        yield
    finally:
        for k, v in saved_env.items():
            if v is not None:
                os.environ[k] = v
            else:
                os.environ.pop(k, None)
        if constants is not None and saved_const is not None:
            constants.HF_HUB_OFFLINE = saved_const


def onnx_config_compatible(path: Path) -> bool:
    """Reject incompatible post-0.13 ONNX re-exports whose int8 encoder outputs blanks."""
    cfg_path = path / "config.json"
    if not cfg_path.is_file():
        return False
    try:
        data = json.loads(cfg_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    if not isinstance(data, dict):
        return False
    # The Dec 2026 post-0.13 re-export added max_audio_samples / encoder_hidden_size
    # alongside an int8 encoder that returns empty/gibberish under onnx-asr 0.13.
    return "max_audio_samples" not in data


def is_onnx_model(name: str) -> bool:
    return (name or "").strip().lower() in ONNX_REPOS


def onnx_dir(name: str) -> Path:
    return models_dir() / f"onnx-{name.strip().lower()}"


def onnx_ready(path: Path) -> bool:
    if not path.is_dir():
        return False
    if not all((path / fn).is_file() and (path / fn).stat().st_size > 0 for fn in ONNX_REQUIRED_FILES):
        return False
    return onnx_config_compatible(path)


def ensure_onnx(name: str, *, allow_network: bool) -> Path:
    key = name.strip().lower()
    if key not in ONNX_REPOS:
        raise ValueError(f"Unsupported ONNX speech model: {name}")
    dest = onnx_dir(key)
    if onnx_ready(dest):
        stay_offline()
        return dest
    if not allow_network:
        raise RuntimeError(
            f"Model '{key}' is missing or incompatible. Open Settings → Speech & privacy → Model & installation "
            f"and download the selected model. Expected location: {dest}. CLI: utterleaf --download-model"
        )
    dest.mkdir(parents=True, exist_ok=True)
    _, repo = ONNX_REPOS[key]
    log.info("Downloading ONNX %s (%s @ %s) into %s (one-time)", key, repo, ONNX_REVISION, dest.name)
    with _temporary_hub_online():
        from huggingface_hub import snapshot_download

        snapshot_download(
            repo,
            revision=ONNX_REVISION,
            local_dir=str(dest),
            cache_dir=str(hub_cache()),
            allow_patterns=list(ONNX_REQUIRED_FILES),
            local_files_only=False,
            force_download=True,
            token=False,
        )
    if not onnx_ready(dest):
        raise RuntimeError(f"Download finished but {dest} is missing required ONNX model files")
    stay_offline()
    return dest


def ct2_dir(name: str) -> Path:
    return models_dir() / f"faster-whisper-{name}"


def ov_dir(repo: str) -> Path:
    return models_dir() / repo.replace("/", "--")


def ct2_ready(path: Path) -> bool:
    # Like onnx_ready: a 0-byte model.bin means an interrupted download and
    # must not count as ready, or the failure surfaces at the first dictation.
    bin_path = path / "model.bin"
    cfg_path = path / "config.json"
    return (
        bin_path.is_file() and bin_path.stat().st_size > 0
        and cfg_path.is_file() and cfg_path.stat().st_size > 0
    )


def ov_ready(path: Path) -> bool:
    if not path.is_dir():
        return False
    return any(path.rglob("*.xml"))


def ensure_ct2(name: str, *, allow_network: bool) -> Path:
    if not name or not _CT2_NAME.fullmatch(name):
        # Static message: the identifier comes from a hand-editable config and
        # is never echoed back. Mirrors ensure_onnx's whitelist discipline.
        raise ValueError(
            "Unsupported model identifier. Choose a model in Settings \u2192 Speech & privacy \u2192 Model & installation."
        )
    dest = ct2_dir(name)
    if ct2_ready(dest):
        stay_offline()
        return dest
    if not allow_network:
        raise RuntimeError(
            f"Model '{name}' is missing. Open Settings → Speech & privacy → Model & installation "
            f"and download the selected model. Expected location: {dest}. CLI: utterleaf --download-model"
        )
    dest.mkdir(parents=True, exist_ok=True)
    log.info("Downloading Whisper %s into %s (one-time)", name, dest)
    with _temporary_hub_online():
        from faster_whisper.utils import download_model

        download_model(
            name,
            output_dir=str(dest),
            cache_dir=str(hub_cache()),
            local_files_only=False,
        )
    if not ct2_ready(dest):
        raise RuntimeError(f"Download finished but {dest} is missing model.bin")
    stay_offline()
    return dest


def ensure_ov(repo: str, *, allow_network: bool) -> Path:
    dest = ov_dir(repo)
    if ov_ready(dest):
        stay_offline()
        return dest
    if not allow_network:
        raise RuntimeError(
            f"OpenVINO model '{repo}' is missing. Open Settings → Speech & privacy → Model & installation "
            f"and download the selected model. Expected location: {dest}. CLI: utterleaf --download-model"
        )
    dest.mkdir(parents=True, exist_ok=True)
    log.info("Downloading OpenVINO %s into %s (one-time)", repo, dest)
    with _temporary_hub_online():
        from huggingface_hub import snapshot_download

        snapshot_download(
            repo,
            local_dir=str(dest),
            cache_dir=str(hub_cache()),
            local_files_only=False,
            token=False,
        )
    if not ov_ready(dest):
        raise RuntimeError(f"Download finished but {dest} has no OpenVINO IR (.xml)")
    stay_offline()
    return dest


def status_lines(name: str, ov_repo: str | None) -> list[str]:
    lines = [f"model cache: {models_dir()}"]
    if is_onnx_model(name):
        dest = onnx_dir(name)
        lines.append(
            f"  {dest.name}: {'ready' if onnx_ready(dest) else 'missing (download on first use)'}"
        )
        return lines
    ct2 = ct2_dir(name)
    lines.append(
        f"  {ct2.name}: {'ready' if ct2_ready(ct2) else 'missing (install from Settings)'}"
    )
    if ov_repo:
        ov = ov_dir(ov_repo)
        lines.append(
            f"  {ov.name}: {'ready' if ov_ready(ov) else 'missing (install from Settings if selected)'}"
        )
    return lines
