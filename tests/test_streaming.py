"""Deterministic tests for LocalAgreement-2 streaming, hybrid hotkeys, and Win32 suppression."""

from __future__ import annotations

from types import SimpleNamespace
import numpy as np
import pytest

from utterleaf.audio import Recorder
from utterleaf.hotkey import HotkeyWatcher
from utterleaf.inject import UTTERLEAF_INPUT_TAG
from utterleaf.streaming import SAMPLE_RATE, StreamCommitter, StreamWord


def test_stream_committer_local_agreement_and_anchor_advance() -> None:
    committer = StreamCommitter()

    # First pass establishes hypothesis; nothing committed yet.
    pass1 = [
        StreamWord("Hello", 0.0, 0.35),
        StreamWord("world", 0.36, 0.72),
        StreamWord("this", 0.75, 1.05),
    ]
    assert committer.feed(pass1, window_start_sample=0, window_duration=1.2) == ""
    assert committer.anchor_sample == 0

    # Skipped inference (None) preserves previous hypothesis without resetting.
    assert committer.feed(None, window_start_sample=0, window_duration=1.3) == ""

    # Second pass confirms agreed prefix safely inside 1.5s buffer.
    pass2 = [
        StreamWord("Hello", 0.0, 0.35),
        StreamWord("world", 0.36, 0.72),
        StreamWord("this", 0.75, 1.05),
        StreamWord("is", 1.08, 1.38),
    ]
    out = committer.feed(pass2, window_start_sample=0, window_duration=1.5)
    assert out == "Hello world this"
    assert committer.anchor_sample > 0
    assert committer.raw_committed == "Hello world this"


def test_stream_committer_preserves_intentional_repetition_and_detects_fell_behind() -> None:
    committer = StreamCommitter()

    # Confirm "it is very" ending at 0.80s
    w1 = [
        StreamWord("it", 0.0, 0.2),
        StreamWord("is", 0.22, 0.45),
        StreamWord("very", 0.48, 0.80),
        StreamWord("good", 0.90, 1.25),
    ]
    committer.feed(w1, 0, 1.35)
    out1 = committer.feed(w1, 0, 1.40)
    assert out1 == "it is very"

    # Next window has a genuine second "very" AFTER the 0.80+0.12s overlap cutoff -> MUST keep!
    anchor = committer.anchor_sample
    w2 = [
        StreamWord("very", 0.35, 0.65),
        StreamWord("good", 0.70, 1.00),
    ]
    committer.feed(w2, anchor, 1.50)
    out2 = committer.feed(w2, anchor, 1.60)
    assert out2 == "very good"
    assert committer.raw_committed == "it is very very good"

    # If window_start jumps far ahead of anchor (buffer rolled past anchor), flag fell_behind!
    assert committer.feed(w2, committer.anchor_sample + SAMPLE_RATE, 2.0) == ""
    assert committer.fell_behind is True
    assert committer.has_committed is False


def test_stream_committer_combine_raw_strips_boundary_echo() -> None:
    committer = StreamCommitter()
    words = [
        StreamWord("First", 0.0, 0.3),
        StreamWord("sentence.", 0.32, 0.7),
        StreamWord("Next", 0.8, 1.1),
    ]
    committer.feed(words, 0, 1.3)
    out = committer.feed(
        [
            StreamWord("First", 0.0, 0.3),
            StreamWord("sentence.", 0.32, 0.7),
            StreamWord("Second", 0.8, 1.1),
        ],
        0,
        1.5,
    )
    assert out == "First sentence."
    combined = committer.combine_raw("sentence. Second sentence here.")
    assert combined == "First sentence. Second sentence here."


def test_recorder_snapshot_from_and_levels_reset_on_start() -> None:
    rec = Recorder()
    rec.input_rate = float(SAMPLE_RATE)
    rec.recording = True
    chunk1 = np.full((SAMPLE_RATE, 1), 0.1, dtype=np.float32)
    chunk2 = np.full((SAMPLE_RATE, 1), 0.2, dtype=np.float32)
    rec._on_audio(chunk1, SAMPLE_RATE, None, None)
    rec._on_audio(chunk2, SAMPLE_RATE, None, None)

    assert len(rec.levels) == 9
    assert rec.levels[-1] > 0.0
    assert rec.level > 0.0

    audio, actual_start = rec.snapshot_from(SAMPLE_RATE, max_seconds=4.0)
    assert actual_start == SAMPLE_RATE
    assert len(audio) == SAMPLE_RATE
    assert np.allclose(audio, 0.2, atol=1e-3)


def test_hotkey_win32_filter_propagates_suppress_exception_and_pairs_win() -> None:
    class FakeSuppress(Exception):
        pass

    events: list[str] = []

    class RealStyleListener:
        def suppress_event(self) -> None:
            raise FakeSuppress()

    watcher = HotkeyWatcher(
        "ctrl+win",
        mode="hold",
        suppress=False,
        on_start=lambda: events.append("start"),
        on_stop=lambda: events.append("stop"),
        on_cancel=lambda: events.append("cancel"),
    )
    watcher._listener = RealStyleListener()

    # Tagged Utterleaf injected event must be ignored (returns False, does not suppress).
    injected = SimpleNamespace(vkCode=0xA2, flags=0x10, dwExtraInfo=UTTERLEAF_INPUT_TAG)
    assert watcher._win32_filter(0x0101, injected) is False

    # Hold Ctrl, then press Win -> must fire start AND propagate FakeSuppress (never swallow!).
    from pynput import keyboard

    watcher._on_press(keyboard.Key.ctrl_l)
    win_down = SimpleNamespace(vkCode=0x5B, flags=0, dwExtraInfo=0)
    with pytest.raises(FakeSuppress):
        watcher._win32_filter(0x0100, win_down)
    assert events == ["start"]

    # Release Ctrl slightly before Win -> stops recording, but Win release STILL suppresses!
    watcher._on_release(keyboard.Key.ctrl_l)
    assert events == ["start", "stop"]
    win_up = SimpleNamespace(vkCode=0x5B, flags=0, dwExtraInfo=0)
    with pytest.raises(FakeSuppress):
        watcher._win32_filter(0x0101, win_up)
    assert not watcher._win_for_ptt


def test_hotkey_hybrid_mode_hold_vs_quick_tap_lock() -> None:
    from pynput import keyboard

    now = [10.0]
    events: list[str] = []
    watcher = HotkeyWatcher(
        "f8",
        mode="hybrid",
        suppress=False,
        on_start=lambda: events.append("start"),
        on_stop=lambda: events.append("stop"),
        on_cancel=lambda: events.append("cancel"),
        on_lock=lambda: events.append("lock"),
        tap_threshold=0.30,
        clock=lambda: now[0],
    )

    # Quick tap (120ms) locks hands-free instead of stopping.
    watcher._on_press(keyboard.Key.f8)
    now[0] += 0.12
    watcher._on_release(keyboard.Key.f8)
    assert events == ["start", "lock"]
    assert watcher.locked

    # Next press while locked stops recording cleanly.
    now[0] += 1.5
    watcher._on_press(keyboard.Key.f8)
    watcher._on_release(keyboard.Key.f8)
    assert events == ["start", "lock", "stop"]
    assert not watcher.locked

    # Longer hold (500ms) stops on release like hold-to-talk.
    now[0] += 1.0
    watcher._on_press(keyboard.Key.f8)
    now[0] += 0.50
    watcher._on_release(keyboard.Key.f8)
    assert events == ["start", "lock", "stop", "start", "stop"]
    assert not watcher.locked


def test_format_live_chunk_and_reconcile_live_tail() -> None:
    from utterleaf.streaming import format_live_chunk, reconcile_live_tail

    c1 = format_live_chunk("um i think utter leaf works", "", remove_fillers=True, vocab=[("utter leaf", "Utterleaf")])
    assert c1 == "I think Utterleaf works"
    c2 = format_live_chunk("Really well.", c1, remove_fillers=True)
    assert c2 == " really well."
    tail = reconcile_live_tail("Well. Next sentence.", c1 + c2)
    assert tail == " Next sentence."


def test_live_typing_question_marks_across_chunks() -> None:
    from utterleaf.streaming import format_live_chunk, reconcile_live_tail

    # Question split across a live chunk and a final tail with a Whisper-emitted period.
    c1 = format_live_chunk("How does this", "", remove_fillers=True)
    assert c1 == "How does this"
    assert reconcile_live_tail("work.", c1) == " work?"

    # Question closed mid-stream inside format_live_chunk.
    c2 = format_live_chunk("work.", "How does this", remove_fillers=True)
    assert c2 == " work?"

    # Unpunctuated question already typed in full before release gets '?' on reconcile.
    assert reconcile_live_tail("", "Is this a whisper model issue") == "?"

    # Multi-sentence live stream where only the last sentence is a question.
    already = "Things seem weird. Can we"
    assert reconcile_live_tail("fix it", already) == " fix it?"

    # Statements must not get '?'.
    assert reconcile_live_tail("works fine.", "When I click save, it") == " works fine."


def test_sentence_anchored_committer_preserves_full_sentence_context() -> None:
    committer = StreamCommitter()

    # Sentence 1, pass 1 & 2 from decode_start_sample=0.
    p1 = [
        StreamWord("Sounds", 0.0, 0.30),
        StreamWord("like", 0.32, 0.55),
        StreamWord("he", 0.58, 0.72),
    ]
    assert committer.feed(p1, window_start_sample=0, window_duration=0.95) == ""
    p2 = p1 + [StreamWord("found", 0.75, 1.05)]
    out1 = committer.feed(p2, window_start_sample=0, window_duration=1.25)
    assert out1 == "Sounds like he"
    assert committer.anchor_sample > 0
    # Mid-sentence: decode_start_sample stays at 0 so ASR keeps full sentence context!
    assert committer.decode_start_sample == 0

    # Pass 3 from decode_start_sample=0 (with 2-sample resample jitter!) re-decodes the
    # full sentence and commits the remaining words without duplicating "Sounds like he".
    p3 = [
        StreamWord("Sounds", 0.0, 0.30),
        StreamWord("like", 0.32, 0.55),
        StreamWord("he", 0.58, 0.72),
        StreamWord("found", 0.75, 1.05),
        StreamWord("the", 1.08, 1.20),
        StreamWord("issue.", 1.22, 1.60),
    ]
    out2 = committer.feed(p3, window_start_sample=2, window_duration=2.10)
    assert out2 == "found"
    assert committer.decode_start_sample == 0

    # Next pass agrees on "the issue." -> finishes Sentence 1 and advances decode_start_sample!
    out3 = committer.feed(p3, window_start_sample=0, window_duration=2.20)
    assert out3 == "the issue."
    assert committer.decode_start_sample > 0
    assert committer.raw_committed == "Sounds like he found the issue."

    # Final release decode starting at decode_start_sample joins cleanly without duplication.
    combined = committer.combine_raw("issue. You might as well fix that.", from_decode_start=True)
    assert combined == "Sounds like he found the issue. You might as well fix that."


def test_sentence_anchored_preserves_repeat_and_slides_long_sentences() -> None:
    committer = StreamCommitter(max_context_seconds=3.0, context_keep_seconds=1.0)
    p1 = [
        StreamWord("it", 0.0, 0.20),
        StreamWord("is", 0.22, 0.45),
        StreamWord("very", 0.48, 0.75),
        StreamWord("very", 0.80, 1.10),
    ]
    committer.feed(p1, 0, 1.20)
    out1 = committer.feed(p1, 0, 1.25)
    assert out1 == "it is very"
    assert committer.decode_start_sample == 0

    # Intentional second "very" at 0.80..1.10 MUST survive sentence-anchored stripping!
    p2 = p1 + [StreamWord("good", 1.15, 1.50), StreamWord("now", 1.55, 1.85)]
    out2 = committer.feed(p2, 0, 2.00)
    assert out2 == "very"
    assert committer.raw_committed == "it is very very"

    # Long uninterrupted sentence past max_context_seconds slides decode_start_sample safely.
    p3 = p2 + [
        StreamWord("and", 2.00, 2.30),
        StreamWord("still", 2.35, 2.80),
        StreamWord("going", 2.85, 3.30),
        StreamWord("strong", 3.35, 3.70),
    ]
    committer.feed(p3, 0, 3.80)
    out3 = committer.feed(p3, 0, 3.90)
    assert "going" in out3
    assert committer.decode_start_sample > 0


def test_live_chunk_capitalization_proper_nouns_and_full_sentence_reconcile() -> None:
    from utterleaf.streaming import format_live_chunk, reconcile_live_tail

    # Capitalizes start of new sentence after '.' (even if ASR emitted lowercase).
    c1 = format_live_chunk("the issue. you might", "Sounds like he located", remove_fillers=True)
    assert c1 == " the issue. You might"
    c2 = format_live_chunk("you might as well", "Sounds like he located the issue.", remove_fillers=True)
    assert c2 == " You might as well"

    # Preserves proper nouns mid-sentence while lowercasing falsely capitalized function words.
    assert format_live_chunk("Parakeet works", "I think", remove_fillers=True) == " Parakeet works"
    assert format_live_chunk("And cant wait, yeah", "I think", remove_fillers=True) == " and can't wait, yeah"

    # Full-sentence final decode reconciles cleanly against a multi-word already-typed prefix.
    already = "Sounds like he found the issue. You might as well"
    assert (
        reconcile_live_tail("You might as well fix that, yeah?", already)
        == " fix that, yeah?"
    )
    # Even if polish tweaked an earlier word in the open sentence, anchor alignment avoids re-typing.
    assert (
        reconcile_live_tail("So you might as well fix that.", already)
        == " fix that."
    )
    # When all words were already typed without terminal punctuation, reconcile appends it.
    assert reconcile_live_tail("You might as well fix that.", "You might as well fix that") == "."
    assert reconcile_live_tail("How does this work?", "How does this work") == "?"


def test_sentence_anchored_committer_immune_to_tdt_timestamp_drift() -> None:
    committer = StreamCommitter()
    p1 = [
        StreamWord("You", 0.0, 0.24),
        StreamWord("might", 0.24, 0.48),
        StreamWord("as", 0.48, 0.64),
        StreamWord("well", 0.64, 0.88),
        StreamWord("fix", 0.96, 1.20),
    ]
    committer.feed(p1, 0, 1.30)
    out1 = committer.feed(p1, 0, 1.35)
    assert out1 == "You might as well"

    # Next pass shifts "as well" right by 160ms (2 TDT frames): must NOT duplicate "as well"!
    p2 = [
        StreamWord("You", 0.0, 0.24),
        StreamWord("might", 0.24, 0.56),
        StreamWord("as", 0.64, 0.80),
        StreamWord("well", 0.80, 1.04),
        StreamWord("fix", 1.12, 1.36),
        StreamWord("that.", 1.44, 1.76),
    ]
    out2 = committer.feed(p2, 0, 2.20)
    assert out2 == "fix"
    out3 = committer.feed(p2, 0, 2.30)
    assert out3 == "that."
    assert committer.raw_committed == "You might as well fix that."


def test_live_command_start_deferral_and_spoken_punctuation() -> None:
    from utterleaf.streaming import format_live_chunk, looks_like_command_start

    # Voice commands & snippet triggers defer live typing so release executes them cleanly.
    for phrase in (
        "Snippet work",
        "Scratch that",
        "Snake case user",
        "Camel case foo",
        "Make a bulleted list",
        "Make this shorter",
        "Heading two",
    ):
        assert looks_like_command_start(phrase), phrase
    assert looks_like_command_start("work email", snippets={"work email": "a@b.com"})
    assert looks_like_command_start("work", snippets={"work email": "a@b.com"})
    assert not looks_like_command_start("Hello world how are you", snippets={"work email": "a@b.com"})

    # Spoken punctuation formats live while typing.
    assert format_live_chunk("Wait comma does this work question mark", "") == "Wait, does this work?"

