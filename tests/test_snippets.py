"""Tests for local voice snippets."""

from __future__ import annotations

import pytest

from utterleaf.snippets import (
    MAX_SNIPPET_CHARS,
    load_snippets,
    match_snippet,
    parse_snippets,
    save_snippets,
    validate_snippets_text,
)


def test_parse_and_match_whole_take_only() -> None:
    table = parse_snippets(
        "# comment\n"
        "my email = alex@example.com\n"
        "Sign Off = Best regards,\\nAlex\n"
        "win path = C:\\\\Users\\\\alex\n"
    )
    assert match_snippet("My email.", table) == "alex@example.com"
    assert match_snippet("snippet my email", table) == "alex@example.com"
    assert match_snippet("  MY   EMAIL! ", table) == "alex@example.com"
    assert match_snippet("sign off", table) == "Best regards,\nAlex"
    assert match_snippet("win path", table) == r"C:\Users\alex"
    # Never fires mid-sentence to avoid accidental expansions.
    assert match_snippet("Please send it to my email soon.", table) is None


def test_polish_snippets_casing_commands_inline_correct_and_backslash_vocab() -> None:
    from utterleaf.dictation_spacing import prepare_delivery
    from utterleaf.polish import polish_local

    # Snippet bypasses all cleanup and command parsing and returns literal payload.
    res = polish_local("snippet sig", snippets={"sig": "scratch that\nBest, Alex"})
    assert res.command == "snippet"
    assert res.text == "scratch that\nBest, Alex"
    assert prepare_delivery(res.text, command=res.command).payload == "scratch that\nBest, Alex"

    # Cleanup-off pauses snippets too.
    raw_res = polish_local("snippet sig", text_cleanup=False, snippets={"sig": "expanded"})
    assert raw_res.text == "snippet sig"

    # Explicit standalone identifier casing commands preserve exact casing.
    assert polish_local("snake case user profile id", vocab=[], snippets={}).text == "user_profile_id"
    assert polish_local("camel case fetch next page", vocab=[], snippets={}).text == "fetchNextPage"
    assert polish_local("pascal case stream committer", vocab=[], snippets={}).text == "StreamCommitter"
    assert polish_local("kebab case dry run", vocab=[], snippets={}).text == "dry-run"
    assert polish_local("screaming snake case max retries", vocab=[], snippets={}).text == "MAX_RETRIES"

    # Ordinary prose discussing naming conventions must NEVER be mangled!
    assert (
        polish_local("I prefer snake case for Python variables.", vocab=[], snippets={}).text
        == "I prefer snake case for Python variables."
    )
    assert (
        polish_local("We use camel case in JavaScript and snake case in Rust.", vocab=[], snippets={}).text
        == "We use camel case in JavaScript and snake case in Rust."
    )

    # Terminal 'correct <old> to <new>' replaces only the last occurrence.
    assert (
        polish_local("Meet Tuesday or Tuesday correct Tuesday to Thursday", vocab=[], snippets={}).text
        == "Meet Tuesday or Thursday."
    )
    # Intent statements and missing targets remain unchanged.
    assert (
        polish_local("I need to correct Tuesday to Thursday.", vocab=[], snippets={}).text
        == "I need to correct Tuesday to Thursday."
    )
    assert (
        polish_local("Meet Monday correct Tuesday to Thursday.", vocab=[], snippets={}).text
        == "Meet Monday correct Tuesday to Thursday."
    )

    # Vocabulary replacement containing backslashes must not crash re.sub.
    assert (
        polish_local("open home dir", vocab=[("home dir", r"C:\Users\alex")], snippets={}).text
        == r"Open C:\Users\alex."
    )

    # Whisper YouTube outro hallucinations are stripped even standalone, while real "Thank you." stays.
    assert polish_local("Thank you for watching.", vocab=[], snippets={}).text == ""
    assert polish_local("Thank you for watching. See you next time. Bye-bye. Bye-bye. Bye-bye.", vocab=[], snippets={}).text == ""
    assert polish_local("Thanks so much for watching!", vocab=[], snippets={}).text == ""
    assert polish_local("Done. Thank you for watching. See you next time. Bye-bye.", vocab=[], snippets={}).text == "Done."
    assert polish_local("Thank you.", vocab=[], snippets={}).text == "Thank you."


def test_validate_and_persist_snippets(tmp_path) -> None:
    dest = tmp_path / "snippets.txt"
    save_snippets("cal link = https://cal.com/alex/30m\n", path=dest)
    loaded = load_snippets(dest)
    assert loaded == {"cal link": "https://cal.com/alex/30m"}

    with pytest.raises(ValueError, match="Snippet line 2"):
        validate_snippets_text("ok = fine\nbroken line without equals\n")

    with pytest.raises(ValueError, match=str(MAX_SNIPPET_CHARS)):
        validate_snippets_text("huge = " + "x" * (MAX_SNIPPET_CHARS + 1))
