"""On-screen floating status pill with real-time audio waveform.

Windows uses an in-process per-pixel alpha layered window (UpdateLayeredWindow)
for 2x supersampled glass-capsule rendering, soft drop shadow, eased slide-in,
and 60fps real-envelope voice waveform animation. Other platforms use Tk.
"""

from __future__ import annotations

import logging
import math
import queue
import subprocess
import sys
import threading
import time
from typing import Callable, Sequence

from utterleaf.host import pill_kind, ui_font

log = logging.getLogger("utterleaf")

LOOK = {
    "loading": ("Loading", "#142422", "#2DD4BF"),
    "listening": ("Listening", "#2B1618", "#E46962"),
    "locked": ("Listening (locked)", "#142422", "#2DD4BF"),
    "transcribing": ("Transcribing", "#2A2416", "#E8C468"),
    "pasted": ("Pasted", "#14291C", "#6BCB8B"),
    "clipboard": ("On clipboard", "#1C1B1F", "#E8C468"),
    "missed": ("Didn't hear", "#1C1B1F", "#938F99"),
    "too_short": ("Too short", "#1C1B1F", "#938F99"),
    # Failures. Red accent, and the caption carries the detail.
    "no_mic": ("Microphone unavailable", "#2B1618", "#E46962"),
    "capture_error": ("Recording interrupted", "#2B1618", "#E46962"),
    "engine": ("Speech model unavailable", "#2B1618", "#E46962"),
    "transcribe": ("Couldn't transcribe", "#2B1618", "#E46962"),
    # This key also covers copy, edit, and review failures; the caption names it.
    "no_paste": ("Needs attention", "#2B1618", "#E46962"),
}

ERROR_KINDS = frozenset({"no_mic", "capture_error", "engine", "transcribe", "no_paste"})

# Queue items: ("kind", caption) from set(), or "quit" from close().
PillItem = str | tuple[str, str]


def recording_caption(remaining: float, draft: str = "") -> str:
    seconds = max(0, math.ceil(remaining))
    clock = f"{seconds // 60}:{seconds % 60:02d} left"
    if seconds <= 10:
        clock += " · Finishing soon"
    return f"{clock} · {draft}" if draft else clock


def appearance(kind: str) -> tuple[str, str, str] | None:
    if kind == "hide" or kind not in LOOK:
        return None
    return LOOK[kind]


def pill_backend():
    """In-process renderer, or None when the pill is a child process (Tk main thread)."""
    if pill_kind() == "win32":
        return _run_win32
    return None


def encode_pill(kind: str, caption: str = "") -> str:
    caption = (caption or "").replace("\n", " ").replace("\t", " ")
    return f"{kind}\t{caption}\n"


def decode_pill(line: str) -> PillItem:
    raw = line.rstrip("\n\r")
    if raw == "quit":
        return "quit"
    if "\t" in raw:
        kind, caption = raw.split("\t", 1)
        return kind, caption
    return raw, ""


def spawn_pill_process():
    """Child whose main thread owns Tk. Same trick as --settings."""
    kwargs: dict = {
        "stdin": subprocess.PIPE,
        "stdout": subprocess.DEVNULL,
        "stderr": subprocess.DEVNULL,
        "text": True,
        "encoding": "utf-8",
    }
    if sys.platform == "win32":
        kwargs["creationflags"] = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    exe = sys.executable
    if getattr(sys, "frozen", False):
        return subprocess.Popen([exe, "--pill"], **kwargs)
    return subprocess.Popen([exe, "-m", "utterleaf", "--pill"], **kwargs)


def run_pill() -> int:
    """`--pill` entry: Tk on this process's main thread, commands on stdin."""
    q: queue.Queue[PillItem] = queue.Queue()

    def reader() -> None:
        try:
            for line in sys.stdin:
                item = decode_pill(line)
                q.put(item)
                if item == "quit":
                    return
        except Exception:
            log.debug("Pill stdin closed", exc_info=True)
        q.put("quit")

    threading.Thread(target=reader, daemon=True, name="utterleaf-pill-stdin").start()
    _run_tk(q)
    return 0


def _guarded(target):
    """A dead pill must never take the app with it."""

    def run(
        q: queue.Queue[PillItem],
        level_source: Callable[[], float] | None = None,
        levels_source: Callable[[], Sequence[float]] | None = None,
        register_wake: Callable[[Callable[[], None] | None], None] | None = None,
    ) -> None:
        try:
            try:
                target(q, level_source, levels_source, register_wake)
            except TypeError:
                try:
                    target(q, level_source, levels_source)
                except TypeError:
                    try:
                        target(q, level_source)
                    except TypeError:
                        target(q)
        except Exception:
            log.exception("Indicator stopped; continuing without the pill")

    return run


class Indicator:
    def __init__(
        self,
        enabled: bool = True,
        level_source: Callable[[], float] | None = None,
        levels_source: Callable[[], Sequence[float]] | None = None,
    ) -> None:
        self.enabled = enabled
        self._level_source = level_source
        self._levels_source = levels_source
        self._q: queue.Queue[PillItem] = queue.Queue()
        self._thread: threading.Thread | None = None
        self._proc: subprocess.Popen | None = None
        self._wake_fn: Callable[[], None] | None = None
        self._write_lock = threading.Lock()
        self._lifecycle_lock = threading.RLock()

    def set_level_source(self, source: Callable[[], float] | None) -> None:
        self._level_source = source

    def set_levels_source(self, source: Callable[[], Sequence[float]] | None) -> None:
        self._levels_source = source

    def _read_level(self) -> float:
        src = self._level_source
        if src is None:
            return 0.0
        try:
            return max(0.0, min(1.0, float(src())))
        except Exception:
            return 0.0

    def _read_levels(self) -> tuple[float, ...]:
        src = self._levels_source
        if src is None:
            return ()
        try:
            vals = src()
            return tuple(max(0.0, min(1.0, float(v))) for v in vals)
        except Exception:
            return ()

    def start(self) -> None:
        with self._lifecycle_lock:
            if not self.enabled:
                return
            if self._thread is not None:
                if self._thread.is_alive():
                    return
                self._thread = None
            if self._proc is not None:
                if self._proc.poll() is None:
                    return
                self._proc = None
            target = pill_backend()
            if target is not None:
                # A previous worker may have stopped before consuming its queue.
                self._q = queue.Queue()
                self._wake_fn = None
                self._thread = threading.Thread(
                    target=_guarded(target),
                    args=(self._q, self._read_level, self._read_levels, self._register_wake),
                    name="utterleaf-indicator",
                    daemon=True,
                )
                self._thread.start()
                return
            try:
                self._proc = spawn_pill_process()
            except Exception:
                log.exception("Could not start the status pill")
                self.enabled = False

    def _register_wake(self, fn: Callable[[], None] | None) -> None:
        self._wake_fn = fn

    def _wake(self) -> None:
        fn = self._wake_fn
        if fn is not None:
            try:
                fn()
            except Exception:
                pass

    def set(self, kind: str, caption: str = "") -> None:
        if not self.enabled:
            return
        if self._proc is not None:
            self._write(encode_pill(kind, caption))
            return
        self._q.put((kind, caption or ""))
        self._wake()

    def _write(self, payload: str) -> None:
        proc = self._proc
        if proc is None or proc.stdin is None:
            return
        try:
            with self._write_lock:
                proc.stdin.write(payload)
                proc.stdin.flush()
        except Exception:
            log.debug("Pill process gone", exc_info=True)
            self.enabled = False

    def close(self) -> None:
        with self._lifecycle_lock:
            self.enabled = False
            proc = self._proc
            if proc is not None:
                self._write("quit\n")
                try:
                    if proc.stdin is not None:
                        proc.stdin.close()
                except OSError:
                    pass
                try:
                    proc.wait(timeout=1)
                except subprocess.TimeoutExpired:
                    # Only terminate the child that this Indicator created.
                    proc.terminate()
                    try:
                        proc.wait(timeout=1)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait(timeout=1)
                self._proc = None
            worker = self._thread
            if worker is not None:
                self._q.put("quit")
                self._wake()
                if worker is not threading.current_thread():
                    worker.join(timeout=2)
                if not worker.is_alive():
                    self._thread = None
                else:
                    # Retain the handle so start() cannot overlap this worker.
                    log.warning("Indicator is still shutting down")


def _hex_bgr(value: str) -> int:
    raw = value.lstrip("#")
    r, g, b = int(raw[0:2], 16), int(raw[2:4], 16), int(raw[4:6], 16)
    return r | (g << 8) | (b << 16)


def _hex_rgb(value: str) -> tuple[int, int, int]:
    raw = value.lstrip("#")
    return int(raw[0:2], 16), int(raw[2:4], 16), int(raw[4:6], 16)


def _waveform_heights(
    bars: int,
    level: float,
    phase: float,
    mode: str = "listening",
    history: Sequence[float] = (),
) -> list[float]:
    """Compute normalized bar heights in [0.14, 1.0] for a sleek symmetrical waveform.

    When ``history`` is provided during listening, recent real audio energy
    radiates outward symmetrically from the center bar so every spoken syllable
    creates a tactile, organic ripple.
    """
    center = (bars - 1) / 2.0
    heights: list[float] = []
    hist_len = len(history)
    for i in range(bars):
        dist = abs(i - center) / max(1.0, center)
        envelope = 1.0 - 0.50 * (dist ** 1.55)
        if mode == "listening":
            if hist_len >= bars:
                # Center bar tracks newest audio energy; outer bars lag smoothly.
                lag = int(round(abs(i - center)))
                sample = history[max(0, hist_len - 1 - lag)]
                energy = max(sample, level * 0.45)
            else:
                energy = level
            ripple = 0.72 + 0.18 * math.sin(phase * 6.8 + i * 1.05) + 0.10 * math.cos(phase * 10.3 - i * 1.4)
            idle_breath = 0.14 + 0.04 * math.sin(phase * 2.6 + i * 0.7)
            val = idle_breath + energy * envelope * ripple * 0.88
        elif mode == "transcribing":
            wave = 0.5 + 0.5 * math.sin(phase * 5.8 - i * 0.65)
            val = 0.16 + 0.56 * envelope * (wave ** 1.35)
        else:
            pulse = 0.5 + 0.5 * math.sin(phase * 3.6 - i * 0.45)
            val = 0.15 + 0.34 * envelope * pulse
        heights.append(max(0.14, min(1.0, val)))
    return heights


def _load_font(size: int, bold: bool = False):
    from PIL import ImageFont

    candidates = (
        ("seguisb.ttf", "segoeuib.ttf", "segoeui.ttf")
        if bold
        else ("segoeui.ttf", "arial.ttf")
    )
    for name in candidates:
        try:
            return ImageFont.truetype(name, size)
        except OSError:
            continue
    return ImageFont.load_default()


def _build_glass_capsule(
    pill_w: int,
    pill_h: int,
    radius: int,
    shadow_pad: int,
    accent: tuple[int, int, int],
    is_error: bool,
):
    """Build a 2x supersampled dark-glass capsule with top specular rim and soft shadow."""
    from PIL import Image, ImageDraw, ImageFilter

    total_w = pill_w + shadow_pad * 2
    total_h = pill_h + shadow_pad * 2
    base = Image.new("RGBA", (total_w, total_h), (0, 0, 0, 0))

    # Soft diffused ambient drop shadow.
    shadow = Image.new("RGBA", (total_w, total_h), (0, 0, 0, 0))
    sdraw = ImageDraw.Draw(shadow)
    sdraw.rounded_rectangle(
        (shadow_pad, shadow_pad + 3, shadow_pad + pill_w, shadow_pad + pill_h + 3),
        radius=radius,
        fill=(0, 0, 0, 145),
    )
    shadow = shadow.filter(ImageFilter.GaussianBlur(radius=6))
    base.alpha_composite(shadow)

    # 2x supersampled glass body with subtle vertical gradient + 1px specular border.
    ss = 2
    hi_w, hi_h = total_w * ss, total_h * ss
    x0, y0 = shadow_pad * ss, shadow_pad * ss
    x1, y1 = (shadow_pad + pill_w) * ss, (shadow_pad + pill_h) * ss
    top_rgb = (36, 20, 22) if is_error else (28, 32, 40)
    bot_rgb = (22, 12, 14) if is_error else (14, 16, 21)

    grad = Image.new("RGBA", (hi_w, hi_h), (0, 0, 0, 0))
    gdraw = ImageDraw.Draw(grad)
    span = max(1, y1 - y0)
    for y in range(y0, y1 + 1):
        t = (y - y0) / span
        r = int(top_rgb[0] + (bot_rgb[0] - top_rgb[0]) * t)
        g = int(top_rgb[1] + (bot_rgb[1] - top_rgb[1]) * t)
        b = int(top_rgb[2] + (bot_rgb[2] - top_rgb[2]) * t)
        gdraw.line([(x0, y), (x1, y)], fill=(r, g, b, 238))

    mask = Image.new("L", (hi_w, hi_h), 0)
    mdraw = ImageDraw.Draw(mask)
    mdraw.rounded_rectangle((x0, y0, x1, y1), radius=radius * ss, fill=255)
    body = Image.new("RGBA", (hi_w, hi_h), (0, 0, 0, 0))
    body.paste(grad, (0, 0), mask)

    # Crisp outer rim + faint top-edge specular sheen.
    bdraw = ImageDraw.Draw(body)
    border_rgba = (accent[0], accent[1], accent[2], 115) if is_error else (255, 255, 255, 38)
    bdraw.rounded_rectangle(
        (x0, y0, x1, y1),
        radius=radius * ss,
        outline=border_rgba,
        width=ss,
    )
    if not is_error:
        inset = radius * ss // 2
        bdraw.line(
            [(x0 + inset, y0 + ss), (x1 - inset, y0 + ss)],
            fill=(255, 255, 255, 28),
            width=ss,
        )

    pill_layer = body.resize((total_w, total_h), Image.Resampling.LANCZOS)
    base.alpha_composite(pill_layer)
    return base


def _wrap_text_pixels(text: str, font, max_px: int, max_lines: int = 2) -> list[str]:
    """Wrap text using measured glyph pixel width so captions never clip."""
    cleaned = " ".join((text or "").split())
    if not cleaned:
        return []
    words = cleaned.split(" ")
    lines: list[str] = []
    cur = ""
    for idx, word in enumerate(words):
        cand = f"{cur} {word}" if cur else word
        if font.getlength(cand) <= max_px:
            cur = cand
            continue
        if cur:
            lines.append(cur)
            if len(lines) >= max_lines:
                last = lines[-1]
                while last and font.getlength(last + "…") > max_px:
                    last = last[:-1].rstrip()
                lines[-1] = (last + "…") if last else "…"
                return lines
            cur = word
        else:
            # Single long token wider than max_px
            trimmed = word
            while trimmed and font.getlength(trimmed + "…") > max_px:
                trimmed = trimmed[:-1]
            lines.append((trimmed + "…") if trimmed else "…")
            if len(lines) >= max_lines:
                return lines
            cur = ""
    if cur:
        if font.getlength(cur) > max_px:
            while cur and font.getlength(cur + "…") > max_px:
                cur = cur[:-1].rstrip()
            cur = (cur + "…") if cur else "…"
        lines.append(cur)
    return lines[:max_lines]


def _render_pill_rgba(
    kind: str,
    label: str,
    accent_hex: str,
    caption: str,
    bars: list[float],
    phase: float,
    alpha_scale: float,
    bg_cache: dict,
    fonts: dict,
) -> tuple[int, int, bytes]:
    """Render a crisp, anti-aliased RGBA pill with soft drop shadow and live waveform."""
    from PIL import Image, ImageDraw

    shadow_pad = 12
    is_waveform_state = kind in ("listening", "locked", "transcribing", "loading")
    is_error = kind in ERROR_KINDS
    # Active dictation & pasted confirmation stay pure minimal animation — never wide.
    has_caption = bool(caption) and not is_waveform_state and kind != "pasted"
    caption_lines: list[str] = []

    if has_caption:
        pill_w = 360
        caption_lines = _wrap_text_pixels(caption, fonts["caption"], pill_w - 48, max_lines=2)
        pill_h = 34 + max(1, len(caption_lines)) * 16
    elif is_waveform_state:
        pill_w = 108
        pill_h = 30
    elif kind == "pasted":
        pill_w = 56
        pill_h = 30
    else:
        pill_w = max(136, int(math.ceil(fonts["label"].getlength(label))) + 48)
        pill_h = 32

    total_w = pill_w + shadow_pad * 2
    total_h = pill_h + shadow_pad * 2
    radius = pill_h // 2 if pill_h <= 38 else 16

    accent = _hex_rgb(accent_hex)
    cache_key = (pill_w, pill_h, radius, accent, is_error)
    base = bg_cache.get(cache_key)
    if base is None:
        base = _build_glass_capsule(pill_w, pill_h, radius, shadow_pad, accent, is_error)
        if len(bg_cache) > 16:
            bg_cache.clear()
        bg_cache[cache_key] = base

    img = base.copy()
    draw = ImageDraw.Draw(img)
    ox, oy = shadow_pad, shadow_pad

    if is_waveform_state:
        # Pure ultra-minimal capsule: soft breathing indicator dot + 9 live bars.
        cy = oy + pill_h / 2.0
        pulse = 0.60 + 0.40 * math.sin(phase * 4.8)
        dot_x = ox + 15.0
        draw.ellipse(
            (dot_x - 5.5, cy - 5.5, dot_x + 5.5, cy + 5.5),
            fill=(accent[0], accent[1], accent[2], int(52 * pulse)),
        )
        draw.ellipse(
            (dot_x - 3.0, cy - 3.0, dot_x + 3.0, cy + 3.0),
            fill=(accent[0], accent[1], accent[2], 248),
        )
        bar_w = 2.6
        bar_gap = 4.2
        start_x = ox + 29.0
        max_h = pill_h - 11
        bar_rgb = (244, 247, 251) if kind in ("listening", "locked") else accent
        for idx, h_norm in enumerate(bars):
            bh = max(3.5, h_norm * max_h)
            bx0 = start_x + idx * (bar_w + bar_gap)
            draw.rounded_rectangle(
                (bx0, cy - bh / 2.0, bx0 + bar_w, cy + bh / 2.0),
                radius=1.3,
                fill=(bar_rgb[0], bar_rgb[1], bar_rgb[2], int(165 + 90 * h_norm)),
            )
    elif kind == "pasted":
        # Tiny minimal glowing green checkmark capsule.
        cx = ox + pill_w / 2.0
        cy = oy + pill_h / 2.0
        draw.ellipse(
            (cx - 9, cy - 9, cx + 9, cy + 9),
            fill=(accent[0], accent[1], accent[2], 36),
        )
        draw.line(
            [(cx - 5, cy + 0.5), (cx - 1.2, cy + 4.2), (cx + 5.5, cy - 3.8)],
            fill=(accent[0], accent[1], accent[2], 255),
            width=2,
        )
    else:
        font_lbl = fonts["label"]
        font_cap = fonts["caption"]
        if not has_caption:
            cy = oy + pill_h / 2.0
            draw.ellipse(
                (ox + 14, cy - 3.5, ox + 21, cy + 3.5),
                fill=(accent[0], accent[1], accent[2], 245),
            )
            draw.text(
                (ox + 30, cy),
                label,
                fill=(235, 239, 244, 245),
                font=font_lbl,
                anchor="lm",
            )
        else:
            draw.ellipse(
                (ox + 15, oy + 12, ox + 22, oy + 19),
                fill=(accent[0], accent[1], accent[2], 245),
            )
            draw.text(
                (ox + 30, oy + 16),
                label,
                fill=(240, 242, 246, 248),
                font=font_lbl,
                anchor="lm",
            )
            for idx, line in enumerate(caption_lines):
                draw.text(
                    (ox + 30, oy + 36 + idx * 16),
                    line,
                    fill=(186, 192, 200, 232),
                    font=font_cap,
                    anchor="lm",
                )

    # Fast vectorized RGBA -> premultiplied BGRA conversion (single array pass).
    import numpy as np

    rgba = np.asarray(img, dtype=np.uint8)
    if alpha_scale < 0.999:
        alpha = (rgba[:, :, 3].astype(np.float32) * alpha_scale + 0.5).astype(np.uint16)
    else:
        alpha = rgba[:, :, 3].astype(np.uint16)
    bgra = np.empty_like(rgba)
    bgra[:, :, 0] = ((rgba[:, :, 2].astype(np.uint16) * alpha + 127) // 255).astype(np.uint8)
    bgra[:, :, 1] = ((rgba[:, :, 1].astype(np.uint16) * alpha + 127) // 255).astype(np.uint8)
    bgra[:, :, 2] = ((rgba[:, :, 0].astype(np.uint16) * alpha + 127) // 255).astype(np.uint8)
    bgra[:, :, 3] = alpha.astype(np.uint8)
    return total_w, total_h, bgra.tobytes()


def _run_win32(
    q: queue.Queue[PillItem],
    level_source: Callable[[], float] | None = None,
    levels_source: Callable[[], Sequence[float]] | None = None,
    register_wake: Callable[[Callable[[], None] | None], None] | None = None,
) -> None:
    import ctypes
    from ctypes import wintypes

    user32 = ctypes.windll.user32
    gdi32 = ctypes.windll.gdi32
    kernel32 = ctypes.windll.kernel32
    user32.DefWindowProcW.argtypes = (
        wintypes.HWND,
        wintypes.UINT,
        wintypes.WPARAM,
        wintypes.LPARAM,
    )
    user32.DefWindowProcW.restype = ctypes.c_ssize_t

    user32.SetThreadDpiAwarenessContext.argtypes = (ctypes.c_void_p,)
    user32.SetThreadDpiAwarenessContext.restype = ctypes.c_void_p
    user32.SetThreadDpiAwarenessContext(ctypes.c_void_p(-4))

    def bind(dll, name, result, *args):
        function = getattr(dll, name)
        function.restype = result
        function.argtypes = args

    H, I, U = wintypes.HANDLE, ctypes.c_int, wintypes.UINT
    bind(gdi32, "CreateCompatibleDC", H, H)
    bind(gdi32, "CreateDIBSection", H, H, ctypes.c_void_p, U, ctypes.POINTER(ctypes.c_void_p), H, wintypes.DWORD)
    bind(gdi32, "SelectObject", H, H, H)
    bind(gdi32, "DeleteObject", I, H)
    bind(gdi32, "DeleteDC", I, H)
    bind(user32, "GetDC", H, H)
    bind(user32, "ReleaseDC", I, H, H)
    bind(user32, "GetForegroundWindow", H)
    bind(user32, "GetCursorPos", I, ctypes.c_void_p)
    bind(user32, "MonitorFromWindow", H, H, wintypes.DWORD)
    bind(user32, "MonitorFromPoint", H, ctypes.c_longlong, wintypes.DWORD)
    bind(user32, "GetMonitorInfoW", I, H, ctypes.c_void_p)
    bind(user32, "CreateWindowExW", H, wintypes.DWORD, wintypes.LPCWSTR, wintypes.LPCWSTR,
         wintypes.DWORD, I, I, I, I, H, H, H, ctypes.c_void_p)
    bind(user32, "ShowWindow", I, H, I)
    bind(user32, "DestroyWindow", I, H)
    bind(user32, "IsWindow", I, H)
    bind(user32, "UnregisterClassW", I, wintypes.LPCWSTR, H)
    bind(user32, "SetTimer", ctypes.c_size_t, H, ctypes.c_size_t, U, ctypes.c_void_p)
    bind(user32, "KillTimer", I, H, ctypes.c_size_t)
    bind(user32, "PostMessageW", I, H, U, wintypes.WPARAM, wintypes.LPARAM)
    bind(user32, "UpdateLayeredWindow", I, H, H, ctypes.c_void_p, ctypes.c_void_p,
         H, ctypes.c_void_p, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD)
    bind(kernel32, "GetModuleHandleW", H, wintypes.LPCWSTR)

    WS_POPUP = 0x80000000
    WS_EX_TOPMOST = 0x00000008
    WS_EX_TRANSPARENT = 0x00000020
    WS_EX_TOOLWINDOW = 0x00000080
    WS_EX_NOACTIVATE = 0x08000000
    WS_EX_LAYERED = 0x00080000
    SW_HIDE = 0
    SW_SHOWNOACTIVATE = 4
    WM_TIMER = 0x0113
    WM_DESTROY = 0x0002
    WM_NCHITTEST = 0x0084
    WM_WAKE = 0x8001  # WM_APP + 1
    HTTRANSPARENT = -1
    SPI_GETWORKAREA = 0x0030
    MONITOR_DEFAULTTONEAREST = 2
    ULW_ALPHA = 0x00000002
    AC_SRC_OVER = 0x00
    AC_SRC_ALPHA = 0x01
    DIB_RGB_COLORS = 0

    WNDPROC = ctypes.WINFUNCTYPE(
        ctypes.c_ssize_t, wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM
    )

    class RECT(ctypes.Structure):
        _fields_ = (
            ("left", ctypes.c_long),
            ("top", ctypes.c_long),
            ("right", ctypes.c_long),
            ("bottom", ctypes.c_long),
        )

    class MONITORINFO(ctypes.Structure):
        _fields_ = (
            ("cbSize", wintypes.DWORD),
            ("rcMonitor", RECT),
            ("rcWork", RECT),
            ("dwFlags", wintypes.DWORD),
        )

    class POINT(ctypes.Structure):
        _fields_ = (("x", ctypes.c_long), ("y", ctypes.c_long))

    class SIZE(ctypes.Structure):
        _fields_ = (("cx", ctypes.c_long), ("cy", ctypes.c_long))

    class BLENDFUNCTION(ctypes.Structure):
        _fields_ = (
            ("BlendOp", ctypes.c_byte),
            ("BlendFlags", ctypes.c_byte),
            ("SourceConstantAlpha", ctypes.c_byte),
            ("AlphaFormat", ctypes.c_byte),
        )

    class BITMAPINFOHEADER(ctypes.Structure):
        _fields_ = (
            ("biSize", wintypes.DWORD),
            ("biWidth", ctypes.c_long),
            ("biHeight", ctypes.c_long),
            ("biPlanes", wintypes.WORD),
            ("biBitCount", wintypes.WORD),
            ("biCompression", wintypes.DWORD),
            ("biSizeImage", wintypes.DWORD),
            ("biXPelsPerMeter", ctypes.c_long),
            ("biYPelsPerMeter", ctypes.c_long),
            ("biClrUsed", wintypes.DWORD),
            ("biClrImportant", wintypes.DWORD),
        )

    class WNDCLASSW(ctypes.Structure):
        _fields_ = (
            ("style", wintypes.UINT),
            ("lpfnWndProc", WNDPROC),
            ("cbClsExtra", ctypes.c_int),
            ("cbWndExtra", ctypes.c_int),
            ("hInstance", wintypes.HINSTANCE),
            ("hIcon", wintypes.HICON),
            ("hCursor", wintypes.HCURSOR),
            ("hbrBackground", wintypes.HBRUSH),
            ("lpszMenuName", wintypes.LPCWSTR),
            ("lpszClassName", wintypes.LPCWSTR),
        )

    bind(user32, "RegisterClassW", wintypes.ATOM, ctypes.POINTER(WNDCLASSW))

    bg_cache: dict = {}
    fonts = {
        "label": _load_font(12, bold=True),
        "caption": _load_font(11, bold=False),
    }

    state = {
        "kind": "hide",
        "render_kind": "listening",
        "label": "",
        "caption": "",
        "accent": "#E46962",
        "alpha": 0.0,
        "target_alpha": 0.0,
        "visible": False,
        "smooth_level": 0.0,
        "bars": [0.16] * 9,
        "dirty": False,
        "t0": time.monotonic(),
        "work_area": None,
        "timer_on": False,
    }

    def set_timer_active(want: bool) -> None:
        if want == state["timer_on"]:
            return
        if want:
            if user32.SetTimer(hwnd, 1, 33, None):
                state["timer_on"] = True
        else:
            user32.KillTimer(hwnd, 1)
            state["timer_on"] = False

    # Reusable DIB surface avoids per-frame GDI CreateDIBSection / DeleteObject churn.
    dib = {"dc": None, "bmp": None, "old": None, "bits": None, "size": (0, 0)}

    def release_dib() -> None:
        if dib["dc"]:
            if dib["old"]:
                gdi32.SelectObject(dib["dc"], dib["old"])
            if dib["bmp"]:
                gdi32.DeleteObject(dib["bmp"])
            gdi32.DeleteDC(dib["dc"])
        dib["dc"] = dib["bmp"] = dib["old"] = dib["bits"] = None
        dib["size"] = (0, 0)

    def active_work_area() -> tuple[int, int, int, int]:
        mon = None
        fg = user32.GetForegroundWindow()
        if fg:
            mon = user32.MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST)
        if not mon:
            pt = POINT()
            if user32.GetCursorPos(ctypes.byref(pt)):
                packed = (pt.x & 0xFFFFFFFF) | ((pt.y & 0xFFFFFFFF) << 32)
                mon = user32.MonitorFromPoint(packed, MONITOR_DEFAULTTONEAREST)
        if mon:
            mi = MONITORINFO()
            mi.cbSize = ctypes.sizeof(MONITORINFO)
            if user32.GetMonitorInfoW(mon, ctypes.byref(mi)):
                rc = mi.rcWork
                return (int(rc.left), int(rc.top), int(rc.right), int(rc.bottom))
        area = RECT()
        user32.SystemParametersInfoW(SPI_GETWORKAREA, 0, ctypes.byref(area), 0)
        return (int(area.left), int(area.top), int(area.right), int(area.bottom))

    def position(w: int, h: int, y_offset: int = 0) -> tuple[int, int]:
        left, _top, right, bottom = state["work_area"] or active_work_area()
        x = left + max(0, (right - left - w) // 2)
        y = bottom - h - 2 + y_offset
        return x, y

    def push_frame(w: int, h: int, bgra: bytes, y_offset: int = 0) -> None:
        screen_dc = user32.GetDC(None)
        try:
            if dib["size"] != (w, h) or not dib["dc"] or not dib["bits"]:
                release_dib()
                mem_dc = gdi32.CreateCompatibleDC(screen_dc)
                bmi = BITMAPINFOHEADER()
                bmi.biSize = ctypes.sizeof(BITMAPINFOHEADER)
                bmi.biWidth = w
                bmi.biHeight = -h
                bmi.biPlanes = 1
                bmi.biBitCount = 32
                bits = ctypes.c_void_p()
                hbmp = gdi32.CreateDIBSection(
                    mem_dc, ctypes.byref(bmi), DIB_RGB_COLORS, ctypes.byref(bits), None, 0
                )
                if not hbmp or not bits.value:
                    if hbmp:
                        gdi32.DeleteObject(hbmp)
                    gdi32.DeleteDC(mem_dc)
                    return
                old_bmp = gdi32.SelectObject(mem_dc, hbmp)
                dib["dc"] = mem_dc
                dib["bmp"] = hbmp
                dib["old"] = old_bmp
                dib["bits"] = bits
                dib["size"] = (w, h)
            ctypes.memmove(dib["bits"].value, bgra, len(bgra))
            x, y = position(w, h, y_offset)
            pt_dst = POINT(x, y)
            sz = SIZE(w, h)
            pt_src = POINT(0, 0)
            blend = BLENDFUNCTION(AC_SRC_OVER, 0, 255, AC_SRC_ALPHA)
            user32.UpdateLayeredWindow(
                hwnd,
                screen_dc,
                ctypes.byref(pt_dst),
                ctypes.byref(sz),
                dib["dc"],
                ctypes.byref(pt_src),
                0,
                ctypes.byref(blend),
                ULW_ALPHA,
            )
        finally:
            user32.ReleaseDC(None, screen_dc)

    def apply_kind(kind: str, caption: str = "") -> None:
        look = appearance(kind)
        if look is None:
            if state["kind"] == "hide":
                return
            state["kind"] = "hide"
            state["target_alpha"] = 0.0
            state["dirty"] = True
            # Ensure the fade-out timer restarts even after a static toast (e.g. pasted).
            set_timer_active(True)
            return
        label, _fill, accent = look
        caption = caption.strip()
        if state["kind"] == kind and state["caption"] == caption and state["target_alpha"] == 1.0:
            return
        state["kind"] = kind
        state["render_kind"] = kind
        state["label"] = label
        state["caption"] = caption
        state["accent"] = accent
        state["target_alpha"] = 1.0
        state["dirty"] = True
        if not state["visible"]:
            # Anchor to the monitor of the currently focused window for this take.
            # Actual ShowWindow happens in tick() right after the first frame renders.
            state["work_area"] = active_work_area()
        set_timer_active(True)

    def tick() -> None:
        alpha = state["alpha"]
        target = state["target_alpha"]
        fading = abs(alpha - target) > 0.005
        if fading:
            step = 0.25 if target > alpha else 0.20
            alpha = target if abs(target - alpha) <= step else alpha + (step if target > alpha else -step)
            state["alpha"] = alpha
            state["dirty"] = True

        if alpha <= 0.005 and target == 0.0:
            if state["visible"]:
                user32.ShowWindow(hwnd, SW_HIDE)
                state["visible"] = False
                state["work_area"] = None
            state["dirty"] = False
            set_timer_active(False)
            return

        rkind = state["render_kind"]
        animated = rkind in ("listening", "locked", "transcribing", "loading")
        if not animated and not state["dirty"]:
            if not fading:
                set_timer_active(False)
            return

        phase = time.monotonic() - state["t0"]
        if rkind in ("listening", "locked"):
            raw_lvl = level_source() if level_source is not None else 0.0
            hist = levels_source() if levels_source is not None else ()
            prev = state["smooth_level"]
            k = 0.58 if raw_lvl > prev else 0.28
            state["smooth_level"] = prev + (raw_lvl - prev) * k
            targets = _waveform_heights(9, state["smooth_level"], phase, "listening", hist)
        elif rkind in ("transcribing", "loading"):
            targets = _waveform_heights(9, 0.0, phase, rkind)
        else:
            targets = state["bars"]

        if animated:
            cur = state["bars"]
            state["bars"] = [
                c + (t - c) * (0.50 if t > c else 0.24)
                for c, t in zip(cur, targets)
            ]

        # Eased slide-up on entrance / gentle sink on exit.
        eased = 1.0 - (1.0 - state["alpha"]) ** 3
        y_offset = int(round((1.0 - eased) * 6))

        w, h, bgra = _render_pill_rgba(
            rkind,
            state["label"],
            state["accent"],
            state["caption"],
            state["bars"],
            phase,
            eased,
            bg_cache,
            fonts,
        )
        push_frame(w, h, bgra, y_offset)
        if not state["visible"] and state["alpha"] > 0.005:
            user32.ShowWindow(hwnd, SW_SHOWNOACTIVATE)
            state["visible"] = True
        state["dirty"] = False
        if not animated and abs(state["alpha"] - state["target_alpha"]) <= 0.005:
            set_timer_active(False)

    def drain_and_tick() -> bool:
        item = None
        try:
            while True:
                item = q.get_nowait()
                if item == "quit":
                    user32.DestroyWindow(hwnd)
                    return False
        except queue.Empty:
            pass
        if item is not None:
            if isinstance(item, tuple):
                apply_kind(item[0], item[1] if len(item) > 1 else "")
            else:
                apply_kind(str(item))
        tick()
        return True

    def wndproc(hwnd, msg, wparam, lparam):
        if msg == WM_NCHITTEST:
            return HTTRANSPARENT
        if msg == WM_TIMER or msg == WM_WAKE:
            drain_and_tick()
            return 0
        if msg == WM_DESTROY:
            set_timer_active(False)
            user32.PostQuitMessage(0)
            return 0
        return user32.DefWindowProcW(hwnd, msg, wparam, lparam)

    proc = WNDPROC(wndproc)
    class_name = f"UtterleafIndicator-{threading.get_ident()}"
    wc = WNDCLASSW()
    wc.lpfnWndProc = proc
    wc.hInstance = kernel32.GetModuleHandleW(None)
    wc.hbrBackground = 0
    wc.lpszClassName = class_name
    if not user32.RegisterClassW(ctypes.byref(wc)):
        log.error("Could not register indicator window class")
        return

    hwnd = None
    try:
        ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT
        hwnd = user32.CreateWindowExW(
            ex,
            class_name,
            "Utterleaf",
            WS_POPUP,
            0,
            0,
            132,
            54,
            None,
            None,
            wc.hInstance,
            None,
        )
        if not hwnd:
            log.warning("Could not create indicator window")
            return
        user32.ShowWindow(hwnd, SW_HIDE)
        if register_wake is not None:
            register_wake(lambda h=hwnd: user32.PostMessageW(h, WM_WAKE, 0, 0))
        # Drain any state queued before the HWND finished initializing.
        user32.PostMessageW(hwnd, WM_WAKE, 0, 0)

        msg = wintypes.MSG()
        while user32.GetMessageW(ctypes.byref(msg), None, 0, 0) > 0:
            user32.TranslateMessage(ctypes.byref(msg))
            user32.DispatchMessageW(ctypes.byref(msg))
    finally:
        if register_wake is not None:
            register_wake(None)
        set_timer_active(False)
        release_dib()
        if hwnd and user32.IsWindow(hwnd):
            user32.DestroyWindow(hwnd)
        if not user32.UnregisterClassW(class_name, wc.hInstance):
            log.error("Could not unregister indicator window class")


def _run_tk(q: queue.Queue[PillItem]) -> None:
    try:
        import tkinter as tk
        from tkinter import font as tkfont
    except Exception:
        log.warning("No tkinter; on-screen indicator disabled")
        return

    root = tk.Tk()
    root.overrideredirect(True)
    root.attributes("-topmost", True)
    try:
        root.attributes("-alpha", 0.0)
    except tk.TclError:
        pass
    root.configure(bg="#121418")
    width, height = 160, 38
    canvas = tk.Canvas(root, width=width, height=height, highlightthickness=0, bd=0, bg="#121418")
    canvas.pack()
    family = ui_font()
    headline_font = tkfont.Font(root=root, family=family, size=11, weight="bold")

    def paint(kind: str, caption: str = "") -> None:
        look = appearance(kind)
        w, h = (460, 84) if caption else (160, 38)
        if look is not None:
            w = max(w, headline_font.measure(look[0]) + 58)
        sw, sh = root.winfo_screenwidth(), root.winfo_screenheight()
        canvas.config(width=w, height=h)
        root.geometry(f"{w}x{h}+{(sw - w) // 2}+{sh - h - 56}")
        # Flush the resize synchronously so the window is never narrower
        # than the caption already laid out on the canvas.
        root.update_idletasks()
        canvas.delete("all")
        if look is None:
            try:
                root.attributes("-alpha", 0.0)
            except tk.TclError:
                pass
            return
        label, fill, accent = look
        canvas.create_rectangle(1, 1, w - 2, h - 2, fill="#121418", outline="#2A2E35")
        canvas.create_oval(14, 14, 24, 24, fill=accent, outline=accent)
        canvas.create_text(34, 19, text=label, fill="#E8ECF0", font=headline_font, anchor="w")
        if caption:
            # A character limit alone does not constrain pixels with a
            # proportional font. Wrap to the canvas and ellipsize excess lines.
            shown = caption.replace("\n", " ")[:160]
            item = canvas.create_text(
                18,
                40,
                text=shown,
                fill="#B8C0C8",
                font=(family, 10),
                anchor="nw",
                width=w - 36,
            )
            while shown and canvas.bbox(item)[3] > h - 8:
                shown = shown[:-1].rstrip()
                canvas.itemconfigure(item, text=shown + "…")
        try:
            root.attributes("-alpha", 0.94)
        except tk.TclError:
            pass

    def poll() -> None:
        item = None
        try:
            while True:
                item = q.get_nowait()
                if item == "quit":
                    root.destroy()
                    return
        except queue.Empty:
            pass
        if item is not None:
            if isinstance(item, tuple):
                paint(item[0], item[1] if len(item) > 1 else "")
            else:
                paint(str(item))
        root.after(40, poll)

    root.deiconify()
    paint("hide")
    root.after(40, poll)
    root.mainloop()
