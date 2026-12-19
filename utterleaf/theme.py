"""Utterleaf's shared dark palette, design tokens, Windows chrome, and supersampled modern ttk styles."""

from __future__ import annotations

import sys

from utterleaf.host import ui_font


# Modern obsidian-slate dark palette with Utterleaf emerald accent.
PRIMARY = "#4ADE80"
PRIMARY_HOVER = "#6EE7A0"
PRIMARY_SOLID = "#2CC76F"
ON_PRIMARY = "#071E11"
PRIMARY_CONTAINER = "#14291F"
PRIMARY_BORDER = "#224A36"
ON_PRIMARY_CONTAINER = "#C6F6D5"

SURFACE_LOW = "#0C1011"        # Sidebar, titlebar, deep inputs
SURFACE_BASE = "#111618"       # Page canvas
SURFACE = "#171E21"            # Elevated rounded cards
SURFACE_CONTAINER = "#1F292D"  # Secondary controls & raised pills
SURFACE_HOVER = "#28353B"      # Hover elevation
SURFACE_PRESSED = "#131A1D"
ON_SURFACE = "#EFF4F2"
ON_VARIANT = "#A3B8AF"         # >= 4.5:1 WCAG AA contrast across all card/hover surfaces
OUTLINE = "#5E726B"
OUTLINE_VARIANT = "#243035"    # Subtle hairline card/input border
OUTLINE_HOVER = "#384B52"
ERROR = "#FFB4AB"
WARNING = "#FBBF24"

# Shared design tokens. Font sizes are points, leaving Tk display scaling intact.
SPACING = (4, 8, 12, 16, 24, 32)
TYPE_SCALE = {
    "page_title": (21, "bold"),
    "section_label": (12, "bold"),
    "body": (10,),
    "hint": (9,),
    "caption": (9, "bold"),
}
RADII = (6, 10, 14)
SURFACE_CARD = SURFACE
SURFACE_RAISED = SURFACE_CONTAINER
HAIRLINE = "#243035"
FOCUS_RING = PRIMARY
FOCUS_WIDTH = 2
STATE_HOVER = SURFACE_HOVER
STATE_PRESSED = "#12241C"
STATE_SELECTED = PRIMARY_CONTAINER
DISABLED_CONTENT = "#8B9C92"


def font(role: str = "body"):
    """Return a point-based font token using the platform's UI family."""
    return (ui_font(), *TYPE_SCALE[role])


def _fonts() -> tuple[str, tuple, tuple, tuple, tuple]:
    family = ui_font()
    return family, font("page_title"), font("body"), font("hint"), (family, 10, "bold")


# Dark surfaces for the always-on overlay.
PILL_SURFACE = "#1C1B1F"
PILL_TEXT = "#E6E1E5"
PILL_MUTED = "#CAC4D0"


from utterleaf.brand import STATE_COLORS, leaf_image, leaf_master  # noqa: E402, F401


def _hex_to_rgba(color: str, alpha: int = 255) -> tuple[int, int, int, int]:
    h = color.lstrip("#")
    return int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16), alpha


def _hex_to_colorref(color: str) -> int:
    """Convert #RRGGBB to Win32 COLORREF (0x00BBGGRR)."""
    h = color.lstrip("#")
    r, g, b = int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16)
    return (b << 16) | (g << 8) | r


def apply_windows_chrome(window) -> None:
    """Apply native Windows 10/11 dark titlebar and matching caption color."""
    if sys.platform != "win32":
        return

    def _paint(_event=None) -> None:
        try:
            import ctypes

            hwnd = ctypes.windll.user32.GetParent(window.winfo_id()) or window.winfo_id()
            if not hwnd:
                return
            dwm = ctypes.windll.dwmapi.DwmSetWindowAttribute
            dark = ctypes.c_int(1)
            if dwm(hwnd, 20, ctypes.byref(dark), ctypes.sizeof(dark)) != 0:
                dwm(hwnd, 19, ctypes.byref(dark), ctypes.sizeof(dark))
            caption = ctypes.c_int(_hex_to_colorref(SURFACE_LOW))
            dwm(hwnd, 35, ctypes.byref(caption), ctypes.sizeof(caption))
            text = ctypes.c_int(_hex_to_colorref(ON_SURFACE))
            dwm(hwnd, 36, ctypes.byref(text), ctypes.sizeof(text))
            border = ctypes.c_int(_hex_to_colorref(OUTLINE_VARIANT))
            dwm(hwnd, 34, ctypes.byref(border), ctypes.sizeof(border))
        except Exception:
            pass

    try:
        window.bind("<Map>", _paint, add="+")
        if window.winfo_ismapped():
            _paint()
    except Exception:
        pass


def _render_rounded_rect(
    w: int,
    h: int,
    radius: int,
    fill: str,
    *,
    border: str | None = None,
    border_width: int = 1,
    bg: str | None = None,
    left_accent: str | None = None,
):
    from PIL import Image, ImageDraw

    s = 2
    bg_rgba = _hex_to_rgba(bg, 255) if bg else (0, 0, 0, 0)
    img = Image.new("RGBA", (w * s, h * s), bg_rgba)
    draw = ImageDraw.Draw(img)
    pad = 1
    box = [pad, pad, w * s - 1 - pad, h * s - 1 - pad]
    draw.rounded_rectangle(
        box,
        radius=radius * s,
        fill=_hex_to_rgba(fill),
        outline=_hex_to_rgba(border) if border else None,
        width=border_width * s if border else 0,
    )
    if left_accent:
        bar_w = 3 * s
        inset_y = 8 * s
        draw.rounded_rectangle(
            [pad + 3 * s, inset_y, pad + 3 * s + bar_w, h * s - 1 - inset_y],
            radius=bar_w // 2,
            fill=_hex_to_rgba(left_accent),
        )
    return img.resize((w, h), Image.Resampling.LANCZOS)


def _render_toggle(
    on: bool,
    *,
    hover: bool = False,
    disabled: bool = False,
    bg: str = SURFACE,
):
    from PIL import Image, ImageDraw

    pill_w, gap, h, s = 38, 10, 22, 2
    w = pill_w + gap
    img = Image.new("RGBA", (w * s, h * s), _hex_to_rgba(bg))
    draw = ImageDraw.Draw(img)
    pad = 2
    track_box = [pad, pad, pill_w * s - 1 - pad, h * s - 1 - pad]
    r = (h * s - 2 * pad) // 2

    if disabled:
        track_fill = "#193124" if on else "#1B2326"
        track_border = "#213E2E" if on else "#253035"
        knob_fill = "#6D8F7B" if on else "#546560"
    elif on:
        track_fill = PRIMARY if hover else PRIMARY_SOLID
        track_border = PRIMARY_HOVER if hover else PRIMARY_SOLID
        knob_fill = "#FFFFFF"
    else:
        track_fill = "#2B383E" if hover else "#222E33"
        track_border = "#41545D" if hover else "#33434A"
        knob_fill = "#DCE6E2" if hover else "#9EB0A8"

    draw.rounded_rectangle(
        track_box,
        radius=r,
        fill=_hex_to_rgba(track_fill),
        outline=_hex_to_rgba(track_border),
        width=s,
    )
    knob_d = (h - 6) * s
    ky = (h * s - knob_d) // 2
    kx = (pill_w * s - pad - 3 * s - knob_d) if on else (pad + 3 * s)
    draw.ellipse([kx, ky, kx + knob_d, ky + knob_d], fill=_hex_to_rgba(knob_fill))
    return img.resize((w, h), Image.Resampling.LANCZOS)


def _render_radio(
    selected: bool,
    *,
    hover: bool = False,
    disabled: bool = False,
    bg: str = SURFACE,
):
    from PIL import Image, ImageDraw

    size, gap, s = 18, 8, 2
    w = size + gap
    img = Image.new("RGBA", (w * s, size * s), _hex_to_rgba(bg))
    draw = ImageDraw.Draw(img)
    pad = 2
    outer = [pad, pad, size * s - 1 - pad, size * s - 1 - pad]
    if disabled:
        fill = "#1F3F2E" if selected else "#161E21"
        ring = "#2A503C" if selected else "#2A363B"
        dot = "#7B9E8A"
    elif selected:
        fill = PRIMARY if hover else PRIMARY_SOLID
        ring = PRIMARY_HOVER if hover else PRIMARY_SOLID
        dot = "#081C11"
    else:
        fill = "#1D272B" if hover else "#131A1D"
        ring = PRIMARY if hover else "#42555E"
        dot = None

    draw.ellipse(outer, fill=_hex_to_rgba(fill), outline=_hex_to_rgba(ring), width=int(1.5 * s))
    if selected and dot:
        inset = int(5.5 * s)
        draw.ellipse([inset, inset, size * s - 1 - inset, size * s - 1 - inset], fill=_hex_to_rgba(dot))
    return img.resize((w, size), Image.Resampling.LANCZOS)


def _render_scroll_thumb(color: str, *, bg: str = SURFACE_BASE):
    from PIL import Image, ImageDraw

    w, h, s = 10, 28, 2
    img = Image.new("RGBA", (w * s, h * s), _hex_to_rgba(bg))
    draw = ImageDraw.Draw(img)
    draw.rounded_rectangle(
        [2 * s, 2 * s, w * s - 1 - 2 * s, h * s - 1 - 2 * s],
        radius=3 * s,
        fill=_hex_to_rgba(color),
    )
    return img.resize((w, h), Image.Resampling.LANCZOS)


def nav_icon(name: str, *, active: bool = False, master=None):
    """Render a crisp 2x-supersampled 16x16 monochrome icon for the Settings sidebar."""
    from PIL import Image, ImageDraw, ImageTk

    size, s = 16, 2
    img = Image.new("RGBA", (size * s, size * s), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)
    stroke = _hex_to_rgba(PRIMARY if active else ON_VARIANT)
    lw = 2

    if name == "Dictation":
        draw.rounded_rectangle([11, 3, 21, 18], radius=5, outline=stroke, width=lw)
        draw.arc([7, 10, 25, 24], start=0, end=180, fill=stroke, width=lw)
        draw.line([16, 24, 16, 29], fill=stroke, width=lw)
        draw.line([11, 29, 21, 29], fill=stroke, width=lw)
    elif name == "Vocabulary":
        draw.rounded_rectangle([5, 4, 27, 28], radius=4, outline=stroke, width=lw)
        draw.line([10, 11, 22, 11], fill=stroke, width=lw)
        draw.line([10, 16, 22, 16], fill=stroke, width=lw)
        draw.line([10, 21, 17, 21], fill=stroke, width=lw)
    elif name == "Voice commands":
        draw.rounded_rectangle([4, 5, 28, 27], radius=5, outline=stroke, width=lw)
        draw.line([10, 12, 15, 16, 10, 20], fill=stroke, width=lw)
        draw.line([17, 20, 23, 20], fill=stroke, width=lw)
    elif name == "Engine":
        for x, h_bar in ((6, 8), (11, 18), (16, 24), (21, 16), (26, 10)):
            top = 16 - h_bar // 2
            draw.rounded_rectangle([x - 1, top, x + 1, top + h_bar], radius=1, fill=stroke)
    else:
        draw.ellipse([4, 4, 28, 28], outline=stroke, width=lw)
        draw.ellipse([15, 9, 17, 11], fill=stroke)
        draw.line([16, 14, 16, 23], fill=stroke, width=lw)

    resized = img.resize((size, size), Image.Resampling.LANCZOS)
    return ImageTk.PhotoImage(resized, master=master)


def render_keycaps(hotkey: str, *, bg: str = PRIMARY_CONTAINER, master=None):
    """Render sleek 2x-supersampled dark-glass keyboard keycaps for a hotkey string."""
    from PIL import Image, ImageDraw, ImageFont, ImageTk

    raw = (hotkey or "").strip()
    if not raw:
        return None
    parts = [p.strip().title() for p in raw.split("+") if p.strip()]
    if not parts:
        return None

    s = 2
    try:
        kp_font = ImageFont.truetype("segoeuib.ttf", 11 * s)
    except Exception:
        try:
            kp_font = ImageFont.truetype("arialbd.ttf", 11 * s)
        except Exception:
            kp_font = ImageFont.load_default()

    dummy = Image.new("RGBA", (10, 10))
    d = ImageDraw.Draw(dummy)
    cap_h = 26 * s
    pad_x = 10 * s
    plus_w = 16 * s
    widths: list[int] = []
    for p in parts:
        bb = d.textbbox((0, 0), p, font=kp_font)
        tw = bb[2] - bb[0]
        widths.append(max(26 * s, tw + pad_x * 2))

    total_w = sum(widths) + plus_w * max(0, len(parts) - 1) + 4 * s
    total_h = cap_h + 4 * s
    img = Image.new("RGBA", (total_w, total_h), _hex_to_rgba(bg))
    draw = ImageDraw.Draw(img)

    x = 2 * s
    for idx, (label, cw) in enumerate(zip(parts, widths)):
        draw.rounded_rectangle([x, 3 * s, x + cw, cap_h + 2 * s], radius=6 * s, fill=_hex_to_rgba("#091610"))
        draw.rounded_rectangle(
            [x, 1 * s, x + cw, cap_h],
            radius=6 * s,
            fill=_hex_to_rgba("#1C3A2B"),
            outline=_hex_to_rgba("#387A57"),
            width=s,
        )
        draw.line([x + 6 * s, 2 * s, x + cw - 6 * s, 2 * s], fill=_hex_to_rgba("#5CE58F", 110), width=s)
        bb = draw.textbbox((0, 0), label, font=kp_font)
        tw, th = bb[2] - bb[0], bb[3] - bb[1]
        tx = x + (cw - tw) // 2 - bb[0]
        ty = 1 * s + (cap_h - 1 * s - th) // 2 - bb[1]
        draw.text((tx, ty), label, font=kp_font, fill=_hex_to_rgba("#E4FCEB"))
        x += cw
        if idx < len(parts) - 1:
            pbb = draw.textbbox((0, 0), "+", font=kp_font)
            pw, ph = pbb[2] - pbb[0], pbb[3] - pbb[1]
            draw.text(
                (x + (plus_w - pw) // 2 - pbb[0], (cap_h - ph) // 2 - pbb[1]),
                "+",
                font=kp_font,
                fill=_hex_to_rgba("#6EB88D"),
            )
            x += plus_w

    resized = img.resize((total_w // s, total_h // s), Image.Resampling.LANCZOS)
    return ImageTk.PhotoImage(resized, master=master)


def _install_modern_elements(root, style) -> None:
    """Register supersampled 9-slice rounded elements once per Tk interpreter."""
    from PIL import ImageTk

    if not hasattr(style, "element_names") or not hasattr(style, "element_create"):
        return
    master = root._root() if hasattr(root, "_root") else root
    cache = getattr(master, "_utterleaf_theme_images", None)
    if cache is None:
        cache = {}
        master._utterleaf_theme_images = cache

    if "Utterleaf.Toggle.indicator" in style.element_names():
        return

    def photo(key: str, pil_img):
        img = ImageTk.PhotoImage(pil_img, master=master)
        cache[key] = img
        return img

    # 1. Pill toggle switch for TCheckbutton
    t_off = photo("t_off", _render_toggle(False))
    t_off_h = photo("t_off_h", _render_toggle(False, hover=True))
    t_on = photo("t_on", _render_toggle(True))
    t_on_h = photo("t_on_h", _render_toggle(True, hover=True))
    t_dis_off = photo("t_dis_off", _render_toggle(False, disabled=True))
    t_dis_on = photo("t_dis_on", _render_toggle(True, disabled=True))
    style.element_create(
        "Utterleaf.Toggle.indicator",
        "image",
        t_off,
        ("selected", "disabled", t_dis_on),
        ("disabled", t_dis_off),
        ("selected", "active", t_on_h),
        ("selected", t_on),
        ("active", t_off_h),
        sticky="w",
    )
    style.layout(
        "TCheckbutton",
        [
            (
                "Checkbutton.padding",
                {
                    "sticky": "nswe",
                    "children": [
                        ("Utterleaf.Toggle.indicator", {"side": "left", "sticky": ""}),
                        (
                            "Checkbutton.focus",
                            {
                                "side": "left",
                                "sticky": "w",
                                "children": [("Checkbutton.label", {"sticky": "nswe"})],
                            },
                        ),
                    ],
                },
            )
        ],
    )

    # 2. Anti-aliased radio dot for TRadiobutton
    r_off = photo("r_off", _render_radio(False))
    r_off_h = photo("r_off_h", _render_radio(False, hover=True))
    r_on = photo("r_on", _render_radio(True))
    r_on_h = photo("r_on_h", _render_radio(True, hover=True))
    r_dis_off = photo("r_dis_off", _render_radio(False, disabled=True))
    r_dis_on = photo("r_dis_on", _render_radio(True, disabled=True))
    style.element_create(
        "Utterleaf.Radio.indicator",
        "image",
        r_off,
        ("selected", "disabled", r_dis_on),
        ("disabled", r_dis_off),
        ("selected", "active", r_on_h),
        ("selected", r_on),
        ("active", r_off_h),
        sticky="w",
    )
    style.layout(
        "TRadiobutton",
        [
            (
                "Radiobutton.padding",
                {
                    "sticky": "nswe",
                    "children": [
                        ("Utterleaf.Radio.indicator", {"side": "left", "sticky": ""}),
                        (
                            "Radiobutton.focus",
                            {
                                "side": "left",
                                "sticky": "w",
                                "children": [("Radiobutton.label", {"sticky": "nswe"})],
                            },
                        ),
                    ],
                },
            )
        ],
    )

    # 3. Rounded buttons (secondary, primary, footer, sidebar nav, selected nav)
    btn_n = photo("btn_n", _render_rounded_rect(36, 32, 8, SURFACE_CONTAINER, border=OUTLINE_VARIANT, bg=SURFACE))
    btn_h = photo("btn_h", _render_rounded_rect(36, 32, 8, SURFACE_HOVER, border=OUTLINE_HOVER, bg=SURFACE))
    btn_p = photo("btn_p", _render_rounded_rect(36, 32, 8, SURFACE_PRESSED, border=OUTLINE_VARIANT, bg=SURFACE))
    btn_d = photo("btn_d", _render_rounded_rect(36, 32, 8, "#141A1D", border="#1F292D", bg=SURFACE))
    style.element_create(
        "Utterleaf.Button.bg",
        "image",
        btn_n,
        ("disabled", btn_d),
        ("pressed", btn_p),
        ("active", btn_h),
        border=9,
        padding=2,
        sticky="nsew",
    )
    style.layout(
        "TButton",
        [
            (
                "Utterleaf.Button.bg",
                {
                    "sticky": "nswe",
                    "children": [
                        (
                            "Button.padding",
                            {
                                "sticky": "nswe",
                                "children": [("Button.label", {"sticky": "nswe"})],
                            },
                        )
                    ],
                },
            )
        ],
    )

    pbtn_n = photo("pbtn_n", _render_rounded_rect(36, 32, 8, PRIMARY_SOLID, border=PRIMARY, bg=SURFACE_LOW))
    pbtn_h = photo("pbtn_h", _render_rounded_rect(36, 32, 8, PRIMARY, border=PRIMARY_HOVER, bg=SURFACE_LOW))
    pbtn_p = photo("pbtn_p", _render_rounded_rect(36, 32, 8, "#22A95D", border=PRIMARY_SOLID, bg=SURFACE_LOW))
    pbtn_d = photo("pbtn_d", _render_rounded_rect(36, 32, 8, "#172024", border="#222E33", bg=SURFACE_LOW))
    style.element_create(
        "Utterleaf.PrimaryButton.bg",
        "image",
        pbtn_n,
        ("disabled", pbtn_d),
        ("pressed", pbtn_p),
        ("active", pbtn_h),
        border=9,
        padding=2,
        sticky="nsew",
    )
    style.layout(
        "Primary.TButton",
        [
            (
                "Utterleaf.PrimaryButton.bg",
                {
                    "sticky": "nswe",
                    "children": [
                        (
                            "Button.padding",
                            {
                                "sticky": "nswe",
                                "children": [("Button.label", {"sticky": "nswe"})],
                            },
                        )
                    ],
                },
            )
        ],
    )

    fbtn_n = photo("fbtn_n", _render_rounded_rect(36, 32, 8, SURFACE_CONTAINER, border=OUTLINE_VARIANT, bg=SURFACE_LOW))
    fbtn_h = photo("fbtn_h", _render_rounded_rect(36, 32, 8, SURFACE_HOVER, border=OUTLINE_HOVER, bg=SURFACE_LOW))
    fbtn_p = photo("fbtn_p", _render_rounded_rect(36, 32, 8, SURFACE_PRESSED, border=OUTLINE_VARIANT, bg=SURFACE_LOW))
    fbtn_d = photo("fbtn_d", _render_rounded_rect(36, 32, 8, "#141A1D", border="#1F292D", bg=SURFACE_LOW))
    style.element_create(
        "Utterleaf.FooterButton.bg",
        "image",
        fbtn_n,
        ("disabled", fbtn_d),
        ("pressed", fbtn_p),
        ("active", fbtn_h),
        border=9,
        padding=2,
        sticky="nsew",
    )
    style.layout(
        "Footer.TButton",
        [
            (
                "Utterleaf.FooterButton.bg",
                {
                    "sticky": "nswe",
                    "children": [
                        (
                            "Button.padding",
                            {
                                "sticky": "nswe",
                                "children": [("Button.label", {"sticky": "nswe"})],
                            },
                        )
                    ],
                },
            )
        ],
    )

    nav_n = photo("nav_n", _render_rounded_rect(40, 36, 8, SURFACE_LOW, bg=SURFACE_LOW))
    nav_h = photo("nav_h", _render_rounded_rect(40, 36, 8, "#151D20", border="#1F2A2E", bg=SURFACE_LOW))
    style.element_create("Utterleaf.Nav.bg", "image", nav_n, ("active", nav_h), border=9, padding=2, sticky="nsew")
    style.layout(
        "Nav.TButton",
        [
            (
                "Utterleaf.Nav.bg",
                {
                    "sticky": "nswe",
                    "children": [
                        (
                            "Button.padding",
                            {
                                "sticky": "nswe",
                                "children": [("Button.label", {"sticky": "w"})],
                            },
                        )
                    ],
                },
            )
        ],
    )

    snav_n = photo(
        "snav_n",
        _render_rounded_rect(
            40, 36, 8, PRIMARY_CONTAINER, border=PRIMARY_BORDER, bg=SURFACE_LOW, left_accent=PRIMARY
        ),
    )
    style.element_create(
        "Utterleaf.SelectedNav.bg",
        "image",
        snav_n,
        border=(14, 9, 9, 9),
        padding=(6, 2, 2, 2),
        sticky="nsew",
    )
    style.layout(
        "Selected.Nav.TButton",
        [
            (
                "Utterleaf.SelectedNav.bg",
                {
                    "sticky": "nswe",
                    "children": [
                        (
                            "Button.padding",
                            {
                                "sticky": "nswe",
                                "children": [("Button.label", {"sticky": "w"})],
                            },
                        )
                    ],
                },
            )
        ],
    )

    # 4. Rounded section card, hero card, segmented radio pills, rounded inputs, and model cards
    card_bg = photo("card_bg", _render_rounded_rect(48, 48, 12, SURFACE, border=OUTLINE_VARIANT, bg=SURFACE_BASE))
    style.element_create("Utterleaf.Card.bg", "image", card_bg, border=13, sticky="nsew")
    style.layout("SectionCard.TFrame", [("Utterleaf.Card.bg", {"sticky": "nswe"})])

    hero_bg = photo(
        "hero_bg",
        _render_rounded_rect(48, 48, 12, PRIMARY_CONTAINER, border=PRIMARY_BORDER, bg=SURFACE_BASE),
    )
    style.element_create("Utterleaf.Hero.bg", "image", hero_bg, border=13, sticky="nsew")
    style.layout("HeroCard.TFrame", [("Utterleaf.Hero.bg", {"sticky": "nswe"})])

    seg_off = photo("seg_off", _render_rounded_rect(36, 30, 8, "#12181B", border=OUTLINE_VARIANT, bg=SURFACE))
    seg_off_h = photo("seg_off_h", _render_rounded_rect(36, 30, 8, "#1C262B", border=OUTLINE_HOVER, bg=SURFACE))
    seg_on = photo("seg_on", _render_rounded_rect(36, 30, 8, PRIMARY_CONTAINER, border=PRIMARY_SOLID, bg=SURFACE))
    seg_on_h = photo("seg_on_h", _render_rounded_rect(36, 30, 8, "#1B3B2B", border=PRIMARY, bg=SURFACE))
    seg_dis = photo("seg_dis", _render_rounded_rect(36, 30, 8, "#13181A", border="#1D262A", bg=SURFACE))
    style.element_create(
        "Utterleaf.Seg.bg",
        "image",
        seg_off,
        ("disabled", seg_dis),
        ("selected", "active", seg_on_h),
        ("selected", seg_on),
        ("active", seg_off_h),
        border=9,
        padding=2,
        sticky="nsew",
    )
    style.layout(
        "Segmented.TRadiobutton",
        [
            (
                "Utterleaf.Seg.bg",
                {
                    "sticky": "nswe",
                    "children": [
                        (
                            "Radiobutton.padding",
                            {
                                "sticky": "nswe",
                                "children": [("Radiobutton.label", {"sticky": "nswe"})],
                            },
                        )
                    ],
                },
            )
        ],
    )

    inp_n = photo("inp_n", _render_rounded_rect(40, 32, 8, SURFACE_LOW, border=OUTLINE_VARIANT, bg=SURFACE))
    inp_f = photo("inp_f", _render_rounded_rect(40, 32, 8, SURFACE_LOW, border=PRIMARY, bg=SURFACE))
    inp_h = photo("inp_h", _render_rounded_rect(40, 32, 8, SURFACE_LOW, border=OUTLINE_HOVER, bg=SURFACE))
    inp_d = photo("inp_d", _render_rounded_rect(40, 32, 8, "#13191B", border="#1E272B", bg=SURFACE))
    style.element_create(
        "Utterleaf.Input.field",
        "image",
        inp_n,
        ("disabled", inp_d),
        ("focus", inp_f),
        ("hover", inp_h),
        border=9,
        padding=2,
        sticky="nsew",
    )
    style.layout(
        "TCombobox",
        [
            (
                "Utterleaf.Input.field",
                {
                    "sticky": "nswe",
                    "children": [
                        ("Combobox.downarrow", {"side": "right", "sticky": "ns"}),
                        (
                            "Combobox.padding",
                            {
                                "expand": "1",
                                "sticky": "nswe",
                                "children": [("Combobox.textarea", {"sticky": "nswe"})],
                            },
                        ),
                    ],
                },
            )
        ],
    )
    style.layout(
        "TEntry",
        [
            (
                "Utterleaf.Input.field",
                {
                    "sticky": "nswe",
                    "children": [
                        (
                            "Entry.padding",
                            {
                                "sticky": "nswe",
                                "children": [("Entry.textarea", {"sticky": "nswe"})],
                            },
                        )
                    ],
                },
            )
        ],
    )

    mcard_off = photo("mcard_off", _render_rounded_rect(44, 44, 10, "#12181B", border=OUTLINE_VARIANT, bg=SURFACE))
    mcard_h = photo("mcard_h", _render_rounded_rect(44, 44, 10, "#1A2428", border=OUTLINE_HOVER, bg=SURFACE))
    mcard_on = photo("mcard_on", _render_rounded_rect(44, 44, 10, PRIMARY_CONTAINER, border=PRIMARY_SOLID, bg=SURFACE))
    style.element_create(
        "Utterleaf.ModelCard.bg",
        "image",
        mcard_off,
        ("selected", mcard_on),
        ("active", mcard_h),
        border=11,
        sticky="nsew",
    )
    style.layout(
        "ModelCard.TRadiobutton",
        [
            (
                "Utterleaf.ModelCard.bg",
                {
                    "sticky": "nswe",
                    "children": [
                        (
                            "Radiobutton.padding",
                            {
                                "sticky": "nswe",
                                "children": [("Radiobutton.label", {"sticky": "nw"})],
                            },
                        )
                    ],
                },
            )
        ],
    )

    # 5. Ultra-slim arrowless floating vertical scrollbar
    sb_n = photo("sb_n", _render_scroll_thumb("#2A363B"))
    sb_h = photo("sb_h", _render_scroll_thumb("#3D5058"))
    sb_p = photo("sb_p", _render_scroll_thumb(PRIMARY_SOLID))
    style.element_create(
        "Utterleaf.VScroll.thumb",
        "image",
        sb_n,
        ("pressed", sb_p),
        ("active", sb_h),
        border=(0, 6, 0, 6),
        sticky="ns",
    )
    style.layout(
        "Vertical.TScrollbar",
        [
            (
                "Vertical.Scrollbar.trough",
                {
                    "sticky": "ns",
                    "children": [
                        ("Utterleaf.VScroll.thumb", {"expand": "1", "sticky": "ns"}),
                    ],
                },
            )
        ],
    )


def apply(root) -> None:
    """Paint Settings and artwork windows with the modern dark theme."""
    from tkinter import ttk

    _family, font_title, font_body, font_hint, font_button = _fonts()
    root.configure(bg=SURFACE)
    apply_windows_chrome(root)
    root.option_add("*Text.Font", font_body)
    root.option_add("*TCombobox*Listbox.background", SURFACE)
    root.option_add("*TCombobox*Listbox.foreground", ON_SURFACE)
    root.option_add("*TCombobox*Listbox.selectBackground", PRIMARY_CONTAINER)
    root.option_add("*TCombobox*Listbox.selectForeground", ON_PRIMARY_CONTAINER)

    style = ttk.Style(root)
    try:
        style.theme_use("clam")
    except Exception:
        pass

    try:
        _install_modern_elements(root, style)
    except Exception:
        pass

    style.configure(".", background=SURFACE, foreground=ON_SURFACE, font=font_body)
    style.configure("TFrame", background=SURFACE)
    style.configure("Page.TFrame", background=SURFACE_BASE)
    style.configure("Page.TLabel", background=SURFACE_BASE)
    style.configure("Footer.TFrame", background=SURFACE_LOW)
    style.configure("FooterHint.TLabel", background=SURFACE_LOW, foreground=ON_VARIANT, font=font_hint)
    style.configure("FooterWarn.TLabel", background=SURFACE_LOW, foreground=WARNING, font=(_family, 9, "bold"))
    style.configure("PageHint.TLabel", background=SURFACE_BASE, foreground=ON_VARIANT, font=font_hint)
    style.configure("Card.TFrame", background=SURFACE_CONTAINER, relief="flat")
    style.configure("SectionCard.TFrame", background=SURFACE)
    style.configure("HeroCard.TFrame", background=PRIMARY_CONTAINER)
    style.configure("HeroTitle.TLabel", background=PRIMARY_CONTAINER, foreground=ON_PRIMARY_CONTAINER, font=(_family, 13, "bold"))
    style.configure("HeroBody.TLabel", background=PRIMARY_CONTAINER, foreground="#9ADAB0", font=(_family, 9))
    style.configure("TLabel", background=SURFACE, foreground=ON_SURFACE, font=font_body)
    style.configure("Title.TLabel", background=SURFACE_BASE, foreground=ON_SURFACE, font=font_title)
    style.configure("Subtitle.TLabel", background=SURFACE_BASE, foreground=ON_VARIANT, font=font_body)
    style.configure("Hint.TLabel", background=SURFACE, foreground=ON_VARIANT, font=font_hint)
    style.configure("Card.TLabel", background=SURFACE_CONTAINER, foreground=ON_SURFACE, font=font_body)
    style.configure("StatusReady.TLabel", background=SURFACE, foreground=PRIMARY, font=(_family, 9, "bold"))
    style.configure("StatusWarn.TLabel", background=SURFACE, foreground=WARNING, font=(_family, 9, "bold"))

    for control in ("TCheckbutton", "TRadiobutton"):
        style.configure(
            control,
            background=SURFACE,
            foreground=ON_SURFACE,
            font=font_body,
            focuscolor=PRIMARY,
            padding=(0, 3),
        )
        style.map(
            control,
            background=[("active", SURFACE)],
            foreground=[("disabled", DISABLED_CONTENT)],
        )

    style.configure(
        "Segmented.TRadiobutton",
        background="#12181B",
        foreground=ON_VARIANT,
        font=(_family, 9),
        padding=(12, 6),
        anchor="center",
    )
    style.map(
        "Segmented.TRadiobutton",
        foreground=[("disabled", DISABLED_CONTENT), ("selected", ON_PRIMARY_CONTAINER), ("active", ON_SURFACE)],
        background=[("selected", PRIMARY_CONTAINER), ("active", "#1C262B")],
    )
    style.configure(
        "ModelCard.TRadiobutton",
        background="#12181B",
        foreground=ON_VARIANT,
        font=(_family, 9),
        padding=(12, 10),
        anchor="nw",
    )
    style.map(
        "ModelCard.TRadiobutton",
        foreground=[("selected", ON_PRIMARY_CONTAINER), ("active", ON_SURFACE)],
        background=[("selected", PRIMARY_CONTAINER), ("active", "#1A2428")],
    )

    style.configure(
        "TScrollbar",
        background=HAIRLINE,
        troughcolor=SURFACE_BASE,
        arrowcolor=ON_VARIANT,
        bordercolor=SURFACE_BASE,
        lightcolor=SURFACE_BASE,
        darkcolor=SURFACE_BASE,
        borderwidth=0,
        arrowsize=12,
        gripcount=0,
    )
    style.configure(
        "Vertical.TScrollbar",
        background=SURFACE_BASE,
        troughcolor=SURFACE_BASE,
        bordercolor=SURFACE_BASE,
        lightcolor=SURFACE_BASE,
        darkcolor=SURFACE_BASE,
        borderwidth=0,
        troughrelief="flat",
        width=10,
    )
    style.configure("TNotebook", background=SURFACE_BASE, bordercolor=SURFACE_BASE, borderwidth=0, tabmargins=(0, 0, 0, 4))
    style.configure("TNotebook.Tab", background=SURFACE, foreground=ON_VARIANT, padding=(10, 5), borderwidth=0)
    style.map(
        "TNotebook.Tab",
        background=[("selected", PRIMARY_CONTAINER), ("active", SURFACE_CONTAINER)],
        foreground=[("selected", ON_PRIMARY_CONTAINER), ("active", ON_SURFACE)],
    )
    style.configure(
        "TCombobox",
        fieldbackground=SURFACE_LOW,
        background=SURFACE_CONTAINER,
        foreground=ON_SURFACE,
        arrowcolor=ON_VARIANT,
        bordercolor=OUTLINE_VARIANT,
        lightcolor=OUTLINE_VARIANT,
        darkcolor=OUTLINE_VARIANT,
        padding=(10, 7),
        borderwidth=FOCUS_WIDTH,
        arrowsize=13,
    )
    style.map(
        "TCombobox",
        fieldbackground=[("disabled", "#13191B"), ("readonly", SURFACE_LOW)],
        foreground=[("disabled", DISABLED_CONTENT), ("readonly", ON_SURFACE)],
        bordercolor=[("focus", PRIMARY), ("hover", OUTLINE_HOVER)],
        lightcolor=[("focus", PRIMARY)],
        darkcolor=[("focus", PRIMARY)],
        arrowcolor=[("disabled", DISABLED_CONTENT), ("active", ON_SURFACE)],
    )
    style.configure(
        "TEntry",
        fieldbackground=SURFACE_LOW,
        foreground=ON_SURFACE,
        padding=(10, 7),
        bordercolor=OUTLINE_VARIANT,
        lightcolor=OUTLINE_VARIANT,
        darkcolor=OUTLINE_VARIANT,
    )
    style.configure("Field.TEntry", padding=(10, 7), borderwidth=FOCUS_WIDTH)
    style.map(
        "TEntry",
        foreground=[("disabled", DISABLED_CONTENT)],
        bordercolor=[("focus", PRIMARY)],
        lightcolor=[("focus", PRIMARY)],
        darkcolor=[("focus", PRIMARY)],
    )
    style.configure(
        "TButton",
        background=SURFACE_CONTAINER,
        foreground=ON_SURFACE,
        font=font_body,
        padding=(12, 5),
        relief="flat",
        borderwidth=0,
        focuscolor=PRIMARY,
    )
    style.map("TButton", background=[("pressed", STATE_PRESSED), ("active", STATE_HOVER)],
              foreground=[("disabled", DISABLED_CONTENT)])
    style.configure(
        "Footer.TButton",
        background=SURFACE_CONTAINER,
        foreground=ON_SURFACE,
        font=font_body,
        padding=(14, 6),
        relief="flat",
        borderwidth=0,
        focuscolor=PRIMARY,
    )
    style.map("Footer.TButton", background=[("pressed", STATE_PRESSED), ("active", STATE_HOVER)],
              foreground=[("disabled", DISABLED_CONTENT)])
    style.configure(
        "Primary.TButton",
        background=PRIMARY_SOLID,
        foreground=ON_PRIMARY,
        font=font_button,
        padding=(16, 6),
        relief="flat",
        borderwidth=0,
        focuscolor=ON_PRIMARY,
    )
    style.map("Primary.TButton", background=[("disabled", "#172024"), ("active", PRIMARY)],
              foreground=[("disabled", OUTLINE), ("!disabled", ON_PRIMARY)])
    style.configure("Section.TLabel", background=SURFACE, foreground=ON_SURFACE, font=font("section_label"))
    style.configure("Eyebrow.TLabel", background=SURFACE_BASE, foreground=PRIMARY, font=(_family, 8, "bold"))
    style.configure(
        "Nav.TButton",
        anchor="w",
        padding=(12, 7),
        background=SURFACE_LOW,
        foreground=ON_VARIANT,
        font=(_family, 10),
    )
    style.map("Nav.TButton", background=[("active", "#151D20")], foreground=[("active", ON_SURFACE)])
    style.configure(
        "Selected.Nav.TButton",
        anchor="w",
        padding=(12, 7),
        background=PRIMARY_CONTAINER,
        foreground=ON_PRIMARY_CONTAINER,
        font=font_button,
    )
    style.map("Selected.Nav.TButton", background=[("active", PRIMARY_CONTAINER)],
              foreground=[("active", ON_PRIMARY_CONTAINER)])
    style.configure("TSeparator", background=OUTLINE_VARIANT)
    style.configure("TProgressbar", background=PRIMARY, troughcolor=SURFACE_LOW,
                    borderwidth=0, thickness=7)
