"""Export the shared Utterleaf brand as Windows tray pixels. Run from the repo root."""

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from utterleaf.brand import render_icon

OUT = Path(__file__).resolve().parent

for name, state, foreground in (
    ("ready", "idle", None),
    ("listening", "recording", None),
    ("locked", "recording", "#2DD4BF"),
    ("processing", "busy", None),
    ("error", "error", None),
):
    icon = render_icon(state, size=32, foreground=foreground)
    (OUT / f"{name}.bgra").write_bytes(icon.convert("RGBa").tobytes("raw", "BGRa"))
