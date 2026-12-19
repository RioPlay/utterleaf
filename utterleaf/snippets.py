"""Local voice snippets: whole-take spoken triggers that expand literally."""

from __future__ import annotations

from pathlib import Path

from utterleaf.config import atomic_write_text, snippets_path

MAX_SNIPPETS = 500
MAX_SNIPPET_CHARS = 4000
MAX_SNIPPETS_BYTES = 256 * 1024
_DEFAULT_HEADER = (
    "# One voice snippet per line: trigger phrase = expanded text\n"
    "# Use \\n for line breaks. Triggers match when spoken as a whole take.\n"
    "# Stored locally as plain text. Do not put passwords or secrets here.\n"
    "# my email = alex@example.com\n"
)


def _read_bounded(path: Path) -> str:
    if not path.exists():
        return ""
    raw = path.read_bytes()[:MAX_SNIPPETS_BYTES]
    return raw.decode("utf-8", errors="replace")


def _normalize_trigger(text: str) -> str:
    cleaned = " ".join(text.strip().split()).strip(" .!?,:;")
    return cleaned.casefold()


def _unescape_expansion(raw: str) -> str:
    # Support \n and \t escapes while keeping literal backslashes safe (e.g. \\ -> \).
    out: list[str] = []
    i = 0
    n = len(raw)
    while i < n:
        ch = raw[i]
        if ch == "\\" and i + 1 < n:
            nxt = raw[i + 1]
            if nxt == "n":
                out.append("\n")
                i += 2
                continue
            if nxt == "t":
                out.append("\t")
                i += 2
                continue
            if nxt == "\\":
                out.append("\\")
                i += 2
                continue
        out.append(ch)
        i += 1
    return "".join(out)


def parse_snippets(text: str) -> dict[str, str]:
    """Parse ``trigger = expansion`` lines into a normalized trigger map."""
    mapping: dict[str, str] = {}
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        trigger, expansion = line.split("=", 1)
        key = _normalize_trigger(trigger)
        value = _unescape_expansion(expansion.strip())
        if not key or not value:
            continue
        if len(value) > MAX_SNIPPET_CHARS:
            value = value[:MAX_SNIPPET_CHARS]
        mapping[key] = value
        if len(mapping) >= MAX_SNIPPETS:
            break
    return mapping


def validate_snippets_text(text: str) -> None:
    """Validate editable snippet lines; raises ValueError(message) with line info."""
    count = 0
    for number, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = raw.split("=", 1)
        if len(parts) != 2 or not parts[0].strip() or not parts[1].strip():
            raise ValueError(f"Snippet line {number}: use trigger = expansion.")
        expanded = _unescape_expansion(parts[1].strip())
        if len(expanded) > MAX_SNIPPET_CHARS:
            raise ValueError(
                f"Snippet line {number}: expansion exceeds {MAX_SNIPPET_CHARS} characters."
            )
        count += 1
        if count > MAX_SNIPPETS:
            raise ValueError(f"At most {MAX_SNIPPETS} snippets are supported.")


def load_snippets(path: Path | None = None) -> dict[str, str]:
    path = path or snippets_path()
    text = _read_bounded(path)
    return parse_snippets(text) if text else {}


def snippets_text(path: Path | None = None) -> str:
    return _read_bounded(path or snippets_path())


def save_snippets(text: str, path: Path | None = None) -> Path:
    validate_snippets_text(text)
    return atomic_write_text(path or snippets_path(), text)


def ensure_snippets_file(path: Path | None = None) -> Path:
    target = path or snippets_path()
    if not target.exists():
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(_DEFAULT_HEADER, encoding="utf-8")
    return target


def match_snippet(raw_text: str, snippets: dict[str, str] | None = None) -> str | None:
    """Return literal expansion if the entire take matches a snippet trigger.

    Supports both exact whole-take triggers ("my email") and explicit prefix
    triggers ("snippet my email") without ever firing mid-sentence.
    """
    if not raw_text or not raw_text.strip():
        return None
    table = load_snippets() if snippets is None else snippets
    if not table:
        return None
    key = _normalize_trigger(raw_text)
    if key in table:
        return table[key]
    if key.startswith("snippet "):
        prefixed = key[len("snippet "):].strip()
        if prefixed in table:
            return table[prefixed]
    return None
