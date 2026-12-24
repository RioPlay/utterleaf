"""Global hotkey listener supporting hold, toggle, and hybrid hold-or-tap-to-lock."""

from __future__ import annotations

import logging
import queue
import sys
import threading
import time
from typing import Callable

from pynput import keyboard

from utterleaf.host import is_wayland

MODIFIER_ALIASES: dict[str, keyboard.Key] = {
    "ctrl": keyboard.Key.ctrl,
    "control": keyboard.Key.ctrl,
    "lctrl": keyboard.Key.ctrl_l,
    "left ctrl": keyboard.Key.ctrl_l,
    "rctrl": keyboard.Key.ctrl_r,
    "right ctrl": keyboard.Key.ctrl_r,
    "alt": keyboard.Key.alt,
    "option": keyboard.Key.alt,
    "lalt": keyboard.Key.alt_l,
    "ralt": keyboard.Key.alt_r,
    "altgr": keyboard.Key.alt_gr,
    "shift": keyboard.Key.shift,
    "lshift": keyboard.Key.shift_l,
    "rshift": keyboard.Key.shift_r,
    "win": keyboard.Key.cmd,
    "windows": keyboard.Key.cmd,
    "cmd": keyboard.Key.cmd,
    "command": keyboard.Key.cmd,
    "super": keyboard.Key.cmd,
    "meta": keyboard.Key.cmd,
    "space": keyboard.Key.space,
    "tab": keyboard.Key.tab,
    "caps": keyboard.Key.caps_lock,
    "capslock": keyboard.Key.caps_lock,
}
CANCEL_ALIASES = frozenset({"esc", "escape"})
_UTTERLEAF_INPUT_TAG = 0x55544C46
_WM_KEYDOWN_MSGS = frozenset({0x0100, 0x0104})
_WM_KEYUP_MSGS = frozenset({0x0101, 0x0105})


def parse_hotkey(spec: str) -> set[object]:
    """Turn 'ctrl+shift+space', 'right ctrl', or 'f8' into a set of pynput tokens."""
    tokens: set[object] = set()
    for raw in spec.lower().split("+"):
        part = " ".join(raw.strip().split())
        if not part:
            continue
        if part in CANCEL_ALIASES:
            raise ValueError("Esc is reserved for cancelling dictation. Choose another shortcut.")
        if part in MODIFIER_ALIASES:
            tokens.add(MODIFIER_ALIASES[part])
        elif part.startswith("f") and part[1:].isdigit():
            key = getattr(keyboard.Key, part, None)
            if key is None:
                raise ValueError(f"Unsupported function key '{part.upper()}'. Try F8 or Ctrl+Win.")
            tokens.add(key)
        elif len(part) == 1:
            tokens.add(keyboard.KeyCode.from_char(part))
        else:
            key = getattr(keyboard.Key, part, None)
            if key is None:
                raise ValueError(f"Unknown key '{part}' in hotkey '{spec}'")
            tokens.add(key)
    if not tokens:
        raise ValueError(f"Empty hotkey: '{spec}'")
    return tokens


_GENERIC_MAP: dict[keyboard.Key, tuple[keyboard.Key, ...]] = {
    keyboard.Key.ctrl: (keyboard.Key.ctrl, keyboard.Key.ctrl_l, keyboard.Key.ctrl_r),
    keyboard.Key.alt: (keyboard.Key.alt, keyboard.Key.alt_l, keyboard.Key.alt_r, keyboard.Key.alt_gr),
    keyboard.Key.shift: (keyboard.Key.shift, keyboard.Key.shift_l, keyboard.Key.shift_r),
    keyboard.Key.cmd: (keyboard.Key.cmd, keyboard.Key.cmd_l, keyboard.Key.cmd_r),
}


def _normalize_char(key: object) -> object:
    if isinstance(key, keyboard.KeyCode) and key.char:
        return keyboard.KeyCode.from_char(key.char.lower())
    return key


def _held(down: set[object], wanted: object) -> bool:
    if wanted in _GENERIC_MAP:
        return any(k in down for k in _GENERIC_MAP[wanted])
    if isinstance(wanted, keyboard.KeyCode) and wanted.char:
        return any(
            isinstance(k, keyboard.KeyCode) and k.char and k.char.lower() == wanted.char.lower()
            for k in down
        )
    return wanted in down


def combo_is_down(down: set[object], wanted: set[object]) -> bool:
    return all(_held(down, w) for w in wanted)


def _win_vk_to_key(vk: int) -> keyboard.Key:
    return keyboard.Key.cmd_r if vk == 0x5C else keyboard.Key.cmd_l


class HotkeyWatcher:
    def __init__(
        self,
        spec: str,
        *,
        mode: str,
        suppress: bool,
        on_start: Callable[[], None],
        on_stop: Callable[[], None],
        on_cancel: Callable[[], None],
        on_lock: Callable[[], None] | None = None,
        tap_threshold: float = 0.30,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        self.wanted = parse_hotkey(spec)
        self.mode = mode
        self.suppress = suppress
        self.on_start = on_start
        self.on_stop = on_stop
        self.on_cancel = on_cancel
        self.on_lock = on_lock
        self._tap_threshold = tap_threshold
        self._clock = clock
        self._down: set[object] = set()
        self._active = False
        self._locked = False
        self._pressed_at = 0.0
        self._win_for_ptt = False
        self._swallowed_win: set[int] = set()
        self._listener: keyboard.Listener | None = None
        self._lock = threading.Lock()
        self._dispatch_q: queue.Queue[Callable[[], None] | None] | None = None
        self._dispatch_thread: threading.Thread | None = None

    @property
    def locked(self) -> bool:
        return self._locked

    def _emit(self, fn: Callable[[], None] | None) -> None:
        if fn is None:
            return
        q = self._dispatch_q
        if q is not None and self._dispatch_thread is not None and self._dispatch_thread.is_alive():
            q.put(fn)
            return
        fn()

    def _dispatch_loop(self, q: queue.Queue[Callable[[], None] | None]) -> None:
        while True:
            fn = q.get()
            if fn is None:
                return
            try:
                fn()
            except Exception:
                logging.getLogger("utterleaf").exception("Hotkey callback failed")

    def _combo_down(self) -> bool:
        return combo_is_down(self._down, self.wanted)

    def _on_press(self, key: object) -> None:
        if key == keyboard.Key.esc:
            self._active = False
            self._locked = False
            self._win_for_ptt = False
            self._emit(self.on_cancel)
            return
        token = _normalize_char(key)
        if token in self._down:
            return
        was_down = self._combo_down()
        self._down.add(token)
        if was_down or not self._combo_down():
            return
        if self.mode == "toggle":
            if self._active:
                self._active = False
                self._locked = False
                self._win_for_ptt = False
                self._emit(self.on_stop)
            else:
                self._active = True
                if self._uses_win():
                    self._win_for_ptt = True
                    self._mask_win_start_menu()
                self._emit(self.on_start)
            return
        if self.mode == "hybrid":
            if self._active and self._locked:
                self._active = False
                self._locked = False
                self._emit(self.on_stop)
                return
            if not self._active:
                self._active = True
                self._locked = False
                self._pressed_at = self._clock()
                if self._uses_win():
                    self._win_for_ptt = True
                    self._mask_win_start_menu()
                self._emit(self.on_start)
            return
        if not self._active:
            self._active = True
            self._locked = False
            if self._uses_win():
                self._win_for_ptt = True
                self._mask_win_start_menu()
            self._emit(self.on_start)

    def _on_release(self, key: object) -> None:
        token = _normalize_char(key)
        self._down.discard(token)
        if not _held(self._down, keyboard.Key.cmd):
            # Clear Win suppression only once Win itself is actually released,
            # so releasing Ctrl before Win never leaks a lone Win KEYUP to Start Menu.
            self._win_for_ptt = False
        if self.mode == "hybrid":
            if self._active and not self._locked and not self._combo_down():
                held_for = self._clock() - self._pressed_at
                if held_for < self._tap_threshold:
                    self._locked = True
                    self._emit(self.on_lock)
                else:
                    self._active = False
                    self._emit(self.on_stop)
            return
        if self.mode != "hold":
            return
        if self._active and not self._combo_down():
            self._active = False
            self._emit(self.on_stop)

    def _uses_win(self) -> bool:
        return any(
            key in self.wanted
            for key in (keyboard.Key.cmd, keyboard.Key.cmd_l, keyboard.Key.cmd_r)
        )

    def _mask_win_start_menu(self) -> None:
        """Tap Windows unassigned VK 0xE8 so win32k cancels Start Menu on Win release."""
        if sys.platform != "win32" or not isinstance(self._listener, keyboard.Listener):
            return
        try:
            import ctypes

            INPUT_KEYBOARD = 1
            KEYEVENTF_KEYUP = 0x0002
            VK_MENU_MASK = 0xE8

            class KEYBDINPUT(ctypes.Structure):
                _fields_ = (
                    ("wVk", ctypes.c_ushort),
                    ("wScan", ctypes.c_ushort),
                    ("dwFlags", ctypes.c_ulong),
                    ("time", ctypes.c_ulong),
                    ("dwExtraInfo", ctypes.c_size_t),
                )

            class HARDWAREINPUT(ctypes.Structure):
                _fields_ = (
                    ("uMsg", ctypes.c_ulong),
                    ("wParamL", ctypes.c_ushort),
                    ("wParamH", ctypes.c_ushort),
                )

            class MOUSEINPUT(ctypes.Structure):
                _fields_ = (
                    ("dx", ctypes.c_long),
                    ("dy", ctypes.c_long),
                    ("mouseData", ctypes.c_ulong),
                    ("dwFlags", ctypes.c_ulong),
                    ("time", ctypes.c_ulong),
                    ("dwExtraInfo", ctypes.c_size_t),
                )

            class _INNER(ctypes.Union):
                _fields_ = (("ki", KEYBDINPUT), ("mi", MOUSEINPUT), ("hi", HARDWAREINPUT))

            class INPUT(ctypes.Structure):
                _fields_ = (("type", ctypes.c_ulong), ("ii", _INNER))

            down = INPUT(type=INPUT_KEYBOARD)
            down.ii.ki = KEYBDINPUT(VK_MENU_MASK, 0, 0, 0, _UTTERLEAF_INPUT_TAG)
            up = INPUT(type=INPUT_KEYBOARD)
            up.ii.ki = KEYBDINPUT(VK_MENU_MASK, 0, KEYEVENTF_KEYUP, 0, _UTTERLEAF_INPUT_TAG)
            arr = (INPUT * 2)(down, up)
            ctypes.windll.user32.SendInput(2, ctypes.byref(arr), ctypes.sizeof(INPUT))
        except Exception:
            pass

    def _win32_filter(self, msg, data) -> bool:
        flags = int(getattr(data, "flags", 0) or 0)
        if flags & 0x10:
            # Never let Utterleaf's own tagged synthetic events disturb hotkey state.
            if int(getattr(data, "dwExtraInfo", 0) or 0) == _UTTERLEAF_INPUT_TAG:
                return False
            return True
        vk = getattr(data, "vkCode", None)
        if self._listener is None:
            return True
        # Swallow Win only during Ctrl+Win PTT so lone Win and Win+E / Win+V still work.
        # IMPORTANT: pynput's suppress_event() works by raising SystemHook.SuppressException.
        # Never swallow that exception, and process the hotkey transition BEFORE suppressing.
        if vk not in {0x5B, 0x5C} or not self._uses_win():
            return True
        is_up = msg in _WM_KEYUP_MSGS
        is_down = msg in _WM_KEYDOWN_MSGS
        if is_up:
            # Only suppress Win KEYUP when we suppressed its matching KEYDOWN.
            # If Win was pressed before Ctrl, KEYDOWN reached Windows and our
            # 0xE8 mask key already cancelled Start Menu; passing KEYUP through
            # avoids leaving Windows thinking Win is stuck down.
            if vk not in self._swallowed_win:
                return True
            self._swallowed_win.discard(vk)
            self._on_release(_win_vk_to_key(vk))
            self._listener.suppress_event()
            return False
        hold = self._win_for_ptt or (self._active and not self._locked) or _held(self._down, keyboard.Key.ctrl)
        if not hold:
            return True
        if is_down:
            self._swallowed_win.add(vk)
            self._on_press(_win_vk_to_key(vk))
        self._listener.suppress_event()
        return False

    def start(self) -> None:
        if is_wayland():
            logging.getLogger("utterleaf").info(
                "Wayland: global key listening disabled; bind a desktop shortcut to utterleaf --toggle"
            )
            return
        q: queue.Queue[Callable[[], None] | None] = queue.Queue()
        self._dispatch_q = q
        self._dispatch_thread = threading.Thread(
            target=self._dispatch_loop, args=(q,), name="utterleaf-hotkey-dispatch", daemon=True
        )
        self._dispatch_thread.start()
        kwargs = {}
        if sys.platform == "win32":
            kwargs["win32_event_filter"] = self._win32_filter
        self._listener = keyboard.Listener(
            on_press=self._on_press,
            on_release=self._on_release,
            suppress=self.suppress,
            **kwargs,
        )
        self._listener.start()

    def stop(self) -> None:
        self._win_for_ptt = False
        self._locked = False
        self._swallowed_win.clear()
        if self._listener is not None:
            self._listener.stop()
            self._listener = None
        q = self._dispatch_q
        self._dispatch_q = None
        if q is not None:
            q.put(None)
        worker = self._dispatch_thread
        self._dispatch_thread = None
        if worker is not None and worker is not threading.current_thread():
            worker.join(timeout=1.0)

    def force_start(self) -> None:
        with self._lock:
            if self._active:
                return
            self._active = True
            self._locked = False
        self._emit(self.on_start)

    def reset_active(self) -> None:
        """An automatic recording stop must leave toggle/hybrid ready for a new take."""
        with self._lock:
            self._active = False
            self._locked = False
            self._win_for_ptt = False

    def force_stop(self) -> None:
        with self._lock:
            if not self._active:
                return
            self._active = False
            self._locked = False
            self._win_for_ptt = False
        self._emit(self.on_stop)

    def toggle(self) -> None:
        if self._active:
            self.force_stop()
        else:
            self.force_start()
