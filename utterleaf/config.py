"""Load and save Utterleaf settings from the user config directory."""

from __future__ import annotations

import logging
import math
import os
import json
import sys
import tempfile
import time
from dataclasses import asdict, dataclass, field, fields
from pathlib import Path

from utterleaf.host import default_hotkey

log = logging.getLogger("utterleaf")


def data_dir() -> Path:
    if sys.platform == "win32":
        root = Path(os.environ.get("APPDATA", Path.home() / "AppData" / "Roaming"))
        return root / "Utterleaf"
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Application Support" / "Utterleaf"
    xdg = os.environ.get("XDG_CONFIG_HOME")
    return Path(xdg) / "utterleaf" if xdg else Path.home() / ".config" / "utterleaf"


def config_path() -> Path:
    return data_dir() / "config.toml"


def dictionary_path() -> Path:
    return data_dir() / "dictionary.txt"


def snippets_path() -> Path:
    return data_dir() / "snippets.txt"


def log_path() -> Path:
    return data_dir() / "utterleaf.log"


def models_dir() -> Path:
    return data_dir() / "models"


@dataclass
class Config:
    # Push-to-talk. Empty factory picks a combo that does not fight this OS.
    hotkey: str = field(default_factory=default_hotkey)
    mode: str = "hold"  # hold = push-to-talk | toggle
    # Do not swallow every key. Dedicated-key swallow is a later enhancement.
    suppress_hotkey: bool = False

    # Small on-device model. auto device = NPU, then GPU, then CPU.
    # Settings saves explicit .multilingual or .en pack selections. Bare sizes
    # remain compatible with configs written before explicit pack selection.
    model: str = "small"  # guided sizes/scopes, or a custom local model identifier
    device: str = "auto"  # auto | npu | gpu | cpu
    compute_type: str = "auto"  # auto | int8 | float16 | int8_float16
    language: str = "en"  # ISO code, or "auto"
    # auto = denoise only when the take looks noisy. Whisper prefers raw audio when it's already clean.
    denoise: str = "auto"  # auto | on | off
    # Missing weights stay offline until the user explicitly allows a download.
    allow_network: bool = False
    # Empty = OS default input. A name from Settings / --doctor pins a specific mic.
    microphone: str = ""

    # Local rules only. Unknown keys in an old config.toml (polish, ollama, …) are ignored.
    text_cleanup: bool = True
    speech_end_enabled: bool = False
    speech_end_pause_seconds: float = 1.2
    speech_end_insert: bool = False
    output_format: str = "prose"
    remove_fillers: bool = True
    fix_corrections: bool = True

    restore_clipboard: bool = True
    tray: bool = True
    indicator: bool = False  # Tray status is sufficient by default; overlay is opt-in.
    live_preview: bool = False
    live_typing: bool = False  # Explicit opt-in: stream words directly while speaking (Windows).
    beep: bool = True
    min_seconds: float = 0.35
    # Legacy round-trip field. Continuous desktop recording does not use a timer.
    max_seconds: float = 0.0


def _parse_toml(text: str) -> dict[str, object]:
    try:
        import tomllib
    except ImportError:  # pragma: no cover - py<3.11
        import tomli as tomllib  # type: ignore

    return tomllib.loads(text) if text.strip() else {}


def _dump_toml(cfg: Config) -> str:
    # JSON strings are valid TOML basic strings, including quotes and backslashes.
    quote = lambda value: json.dumps(value, ensure_ascii=False)
    lines = [
        "# Utterleaf settings. Everyday use is Settings; this file reloads when you Save.",
        "# Hand-edits apply the next time Settings saves, or at next launch.",
        "",
        "# hold = push-to-talk. Default hotkey is ctrl+win on Windows, ctrl+shift+space elsewhere.",
        f'hotkey = {quote(cfg.hotkey)}',
        f'mode = {quote(cfg.mode)}',
        f"suppress_hotkey = {str(cfg.suppress_hotkey).lower()}",
        "",
        "# Local model pack. Settings distinguishes multilingual and English-only packs.",
        f'model = {quote(cfg.model)}',
        f'device = {quote(cfg.device)}',
        f'compute_type = {quote(cfg.compute_type)}',
        f'language = {quote(cfg.language)}',
        f'denoise = {quote(cfg.denoise)}',
        f"allow_network = {str(cfg.allow_network).lower()}",
        f'microphone = {quote(cfg.microphone)}',
        "",
        f"text_cleanup = {str(cfg.text_cleanup).lower()}",
        f"speech_end_enabled = {str(cfg.speech_end_enabled).lower()}",
        f"speech_end_pause_seconds = {cfg.speech_end_pause_seconds}",
        f"speech_end_insert = {str(cfg.speech_end_insert).lower()}",
        f'output_format = {quote(cfg.output_format)}',
        f"remove_fillers = {str(cfg.remove_fillers).lower()}",
        f"fix_corrections = {str(cfg.fix_corrections).lower()}",
        "",
        f"restore_clipboard = {str(cfg.restore_clipboard).lower()}",
        f"tray = {str(cfg.tray).lower()}",
        f"indicator = {str(cfg.indicator).lower()}",
        f"live_preview = {str(cfg.live_preview).lower()}",
        f"live_typing = {str(cfg.live_typing).lower()}",
        f"beep = {str(cfg.beep).lower()}",
        f"min_seconds = {cfg.min_seconds}",
        f"max_seconds = {cfg.max_seconds}",
        "",
    ]
    return "\n".join(lines)


def load() -> Config:
    path = config_path()
    if not path.exists():
        return Config()
    try:
        raw = _parse_toml(path.read_text(encoding="utf-8"))
    except ValueError as exc:
        # A malformed or non-UTF-8 file (sync-tool truncation, hand-edit typo)
        # must not brick every launch. TOMLDecodeError and UnicodeDecodeError
        # are both ValueError subclasses. Keep the file for the user and start
        # from defaults; the next Settings save replaces it atomically.
        log.warning("config.toml could not be parsed (%s); starting with defaults", type(exc).__name__)
        _quarantine_corrupt_config(path)
        return Config()
    known = {f.name for f in fields(Config)}
    values = {k: v for k, v in raw.items() if k in known}
    # These opt-ins can trigger network access, an automatic stop, or live insertion.
    # A malformed or hand-edited file must fail closed instead of treating
    # truthy strings or numbers as consent.
    for key in ("allow_network", "speech_end_enabled", "speech_end_insert", "live_typing"):
        if key in values and type(values[key]) is not bool:
            values.pop(key)
    pause = values.get("speech_end_pause_seconds", 1.2)
    if (type(pause) not in {int, float} or not 0.5 <= float(pause) <= 3.0):
        values.pop("speech_end_pause_seconds", None)
    for key in ("min_seconds", "max_seconds"):
        if key not in values:
            continue
        value = values[key]
        # Recording bounds: finite numbers only. bool is not a number here;
        # NaN/inf fail isfinite; negative durations are rejected.
        if type(value) not in {int, float} or not math.isfinite(float(value)) or value < 0:
            values.pop(key, None)
    if "mode" in values and values["mode"] not in {"hold", "toggle", "hybrid"}:
        values.pop("mode", None)
    return Config(**values)


def _quarantine_corrupt_config(path: Path) -> None:
    """Move an unparseable config aside without deleting user data."""
    try:
        stamp = time.strftime("%Y%m%d-%H%M%S")
        path.replace(path.with_name(f"{path.name}.corrupt-{stamp}"))
    except OSError:
        # Locked or unavailable: still start with defaults; the next save
        # replaces the file atomically.
        log.warning("Could not move the corrupt config aside; starting with defaults anyway")


def save(cfg: Config) -> Path:
    return atomic_write_text(config_path(), _dump_toml(cfg))


def atomic_write_text(path: Path, text: str) -> Path:
    """A failed write must not truncate the previously saved file."""
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent,
                                         suffix=".tmp", delete=False) as stream:
            temporary = Path(stream.name)
            stream.write(text)
        temporary.replace(path)
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)
    return path


def ensure_files() -> Config:
    data_dir().mkdir(parents=True, exist_ok=True)
    path = config_path()
    if not path.exists():
        save(Config())
    dict_path = dictionary_path()
    if not dict_path.exists():
        dict_path.write_text(
            "# One replacement per line: spoken form = written form\n"
            "# utter leaf = Utterleaf\n",
            encoding="utf-8",
        )
    return load()


def as_public_dict(cfg: Config) -> dict[str, object]:
    return asdict(cfg)
