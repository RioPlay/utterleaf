import gc
import pytest

from utterleaf.indicator import appearance, decode_pill, encode_pill


def test_recording_countdown_rounding_warning_and_preview():
    from utterleaf.indicator import recording_caption
    assert recording_caption(120) == "2:00 left"
    assert recording_caption(60.1) == "1:01 left"
    assert recording_caption(10, "A live draft") == "0:10 left · Finishing soon · A live draft"
    assert recording_caption(-2) == "0:00 left · Finishing soon"


def test_hide_has_no_appearance() -> None:
    assert appearance("hide") is None
    assert appearance("idle") is None


def test_listening_is_red() -> None:
    look = appearance("listening")
    assert look is not None
    assert look[0] == "Listening"
    assert look[2].lower() == "#e46962"


def test_transcribing_and_loading_are_visible() -> None:
    assert appearance("transcribing")[0] == "Transcribing"
    assert appearance("loading")[0] == "Loading"
    assert appearance("pasted")[0] == "Pasted"
    assert appearance("missed")[0] == "Didn't hear"
    assert appearance("too_short")[0] == "Too short"
    assert appearance("clipboard")[0] == "On clipboard"


def test_error_headlines_distinguish_speech_and_shared_text_failures() -> None:
    assert appearance("engine")[0] == "Speech model unavailable"
    assert appearance("no_paste")[0] == "Needs attention"
    assert appearance("no_mic")[0] == "Microphone unavailable"
    assert appearance("transcribe")[0] == "Couldn't transcribe"


def test_shared_text_failure_preserves_recovery_caption() -> None:
    from utterleaf.indicator import Indicator

    pill = Indicator()
    for caption in (
        "Use Copy last dictation in the tray menu to recover your text.",
        "Copy could not be confirmed. Your recent text is still available in Copy last dictation.",
        "Select your last dictation and delete it manually. This field could not be verified.",
        "Review could not open. Use Copy last dictation in the tray within two minutes.",
    ):
        pill.set("no_paste", caption)
        assert pill._q.get_nowait() == ("no_paste", caption)
        assert decode_pill(encode_pill("no_paste", caption)) == ("no_paste", caption)


def test_live_caption_does_not_change_kind() -> None:
    look = appearance("listening")
    assert look is not None
    assert look[0] == "Listening"


def test_pill_wire_protocol_round_trips() -> None:
    assert decode_pill(encode_pill("listening", "hello")) == ("listening", "hello")
    assert decode_pill("quit\n") == "quit"
    assert decode_pill(encode_pill("missed", "a\tb\nc")) == ("missed", "a b c")


def test_win32_colorref_keeps_listening_red() -> None:
    from utterleaf.indicator import _hex_bgr

    color = _hex_bgr(appearance("listening")[2])
    assert color & 0xFF == 0xE4
    assert (color >> 8) & 0xFF == 0x69
    assert (color >> 16) & 0xFF == 0x62


@pytest.mark.parametrize("kind,caption", [
    ("listening", "W" * 160),
    ("no_mic", "This microphone cannot use the requested audio format. "
     "Choose another input in Settings → Dictation, then try again."),
    ("engine", "Open Settings → Help & diagnostics to check your device and model."),
    ("engine", ""),
    ("no_paste", "Use Copy last dictation in the tray menu to recover your text."),
])
@pytest.mark.ui  # creates a real Tk root; excluded from the default headless run
def test_tk_long_caption_stays_inside_window(monkeypatch, kind, caption):
    import queue
    import time
    import tkinter as tk
    import pytest
    from utterleaf import indicator

    failure = None
    try:
        root = tk.Tk()
    except tk.TclError as exc:
        failure = str(exc)
    if failure is not None:
        gc.collect()
        pytest.skip(f"Tk needs a working display: {failure}")
    monkeypatch.setattr(tk, "Tk", lambda: root)
    events = queue.Queue()
    events.put((kind, caption))
    bounds = []
    deadline = time.monotonic() + 5

    def inspect():
        retrying = False
        try:
            canvas = next(
                (child for child in root.winfo_children() if isinstance(child, tk.Canvas)), None
            )
            texts = [item for item in canvas.find_all() if canvas.type(item) == "text"] if canvas else []
            # The caption paint and the window resize land asynchronously on
            # slow CI; wait until both are visible or the deadline passes.
            ready = (canvas is not None and len(texts) >= (2 if caption else 1)
                     and canvas.winfo_width() >= (460 if caption else 220))
            if not ready and time.monotonic() < deadline:
                root.after(25, inspect)
                retrying = True
                return
            bounds.append(
                ([canvas.bbox(item) for item in texts], canvas.winfo_width(), canvas.winfo_height(),
                 canvas.itemcget(texts[0], "text") if texts else "")
            )
        finally:
            # A retry must keep the mainloop alive; only a finished inspection quits.
            if not retrying:
                events.put("quit")

    try:
        root.after(150, inspect)
        root.after(6000, lambda: events.put("quit"))
        indicator._run_tk(events)
        assert len(bounds) == 1, "caption never rendered within the deadline"
        boxes, width, height, headline = bounds[0]
        assert len(boxes) == (2 if caption else 1), "indicator text item is missing"
        assert headline == indicator.LOOK[kind][0]
        for box in boxes:
            left, top, right, bottom = box
            assert 0 <= left < right <= width - 8
            assert 0 <= top < bottom <= height - 8
    finally:
        monkeypatch.undo()
        try:
            if root.winfo_exists():
                root.destroy()
        except tk.TclError:
            pass
        del root
        gc.collect()


def test_close_waits_for_worker_and_restart_uses_fresh_queue(monkeypatch):
    import threading
    from utterleaf import indicator

    stopped = threading.Event()
    queues = []

    def renderer(events):
        queues.append(events)
        while events.get() != "quit":
            pass
        stopped.set()

    monkeypatch.setattr(indicator, "pill_backend", lambda: renderer)
    pill = indicator.Indicator()
    pill.start()
    worker = pill._thread
    pill.close()
    assert stopped.is_set()
    assert not worker.is_alive()
    pill._q.put("quit")  # stale queued data must not stop the next renderer
    stopped.clear()
    pill.enabled = True
    pill.start()
    pill.close()
    assert stopped.is_set()
    assert len(queues) == 2 and queues[0] is not queues[1]


def test_close_terminates_only_its_unresponsive_child(monkeypatch):
    import io
    import subprocess
    from utterleaf import indicator

    calls = []

    class Child:
        stdin = io.StringIO()

        def wait(self, timeout):
            calls.append("wait")
            if calls == ["wait"]:
                raise subprocess.TimeoutExpired("pill", timeout)
            return 0

        def terminate(self):
            calls.append("terminate")

    pill = indicator.Indicator()
    pill._proc = Child()
    pill.close()
    assert calls == ["wait", "terminate", "wait"]
    assert pill._proc is None
    assert not pill.enabled


def test_waveform_heights_respond_to_voice_level() -> None:
    from utterleaf.indicator import _waveform_heights

    quiet = _waveform_heights(9, 0.0, 1.2, "listening")
    loud = _waveform_heights(9, 0.85, 1.2, "listening")
    assert len(quiet) == 9 and len(loud) == 9
    assert all(0.14 <= v <= 1.0 for v in quiet)
    assert all(0.14 <= v <= 1.0 for v in loud)
    assert sum(loud) > sum(quiet) * 2.0

    shimmer = _waveform_heights(9, 0.0, 0.7, "transcribing")
    assert len(shimmer) == 9 and all(0.14 <= v <= 1.0 for v in shimmer)


def test_render_pill_rgba_produces_valid_premultiplied_frames() -> None:
    from utterleaf.indicator import _load_font, _render_pill_rgba, _waveform_heights

    bg_cache: dict = {}
    fonts = {"label": _load_font(13, bold=True), "caption": _load_font(12, bold=False)}
    bars = _waveform_heights(9, 0.6, 0.5, "listening")

    w, h, raw = _render_pill_rgba("listening", "Listening", "#E46962", "", bars, 0.5, 1.0, bg_cache, fonts)
    assert (w, h) == (132, 54)
    assert len(raw) == w * h * 4
    assert any(raw[3::4])

    # Active waveform states stay compact even when a caption is passed.
    w2, h2, raw2 = _render_pill_rgba("listening", "Listening", "#E46962", "Hello world", bars, 0.5, 1.0, bg_cache, fonts)
    assert (w2, h2) == (w, h) and len(raw2) == w2 * h2 * 4

    # Error states expand to display the detail caption without clipping wide text.
    we, he, rawe = _render_pill_rgba(
        "no_mic", "Microphone unavailable", "#E46962", "W" * 90, bars, 0.5, 1.0, bg_cache, fonts
    )
    assert we > w and he >= 74 and len(rawe) == we * he * 4

    # Locked hands-free state uses the same sleek compact waveform capsule.
    wl, hl, rawl = _render_pill_rgba("locked", "Listening (locked)", "#2DD4BF", "", bars, 0.5, 1.0, bg_cache, fonts)
    assert (wl, hl) == (w, h) and len(rawl) == wl * hl * 4

    # Caption-less long error label widens to fit without clipping.
    w_err, h_err, raw_err = _render_pill_rgba(
        "no_mic", "Microphone unavailable", "#E46962", "", bars, 0.5, 1.0, bg_cache, fonts
    )
    assert w_err >= int(fonts["label"].getlength("Microphone unavailable")) + 48 + 24
    assert len(raw_err) == w_err * h_err * 4

    w3, h3, raw3 = _render_pill_rgba("pasted", "Pasted", "#6BCB8B", "", bars, 0.5, 0.8, bg_cache, fonts)
    assert len(raw3) == w3 * h3 * 4


def test_win32_static_toast_fades_out_to_hidden() -> None:
    import sys
    import time
    import pytest
    from utterleaf.indicator import Indicator

    if sys.platform != "win32":
        pytest.skip("Win32 layered pill test")
    import ctypes

    pill = Indicator()
    pill.start()
    try:
        pill.set("pasted")
        time.sleep(0.35)
        pill.set("hide")
        time.sleep(0.45)
        # Verify the pill window actually finished fading out (IsWindowVisible == 0).
        hwnd = ctypes.windll.user32.FindWindowW(None, "Utterleaf")
        if hwnd:
            assert ctypes.windll.user32.IsWindowVisible(hwnd) == 0
    finally:
        pill.close()


def test_indicator_level_source_clamps_and_guards_errors() -> None:
    from utterleaf.indicator import Indicator

    pill = Indicator(level_source=lambda: 2.5)
    assert pill._read_level() == 1.0
    pill.set_level_source(lambda: -0.5)
    assert pill._read_level() == 0.0
    pill.set_level_source(lambda: 1 / 0)
    assert pill._read_level() == 0.0

