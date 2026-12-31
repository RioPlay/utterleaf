from utterleaf.config import Config, _dump_toml, _parse_toml, ensure_files, load, save
from utterleaf.host import default_hotkey
import pytest


def test_round_trip_defaults() -> None:
    text = _dump_toml(Config())
    parsed = _parse_toml(text)
    loaded = Config(**{k: v for k, v in parsed.items() if hasattr(Config, k)})
    assert loaded.hotkey == default_hotkey()
    assert loaded.model == "small"
    assert loaded.microphone == ""
    assert loaded.remove_fillers is True
    assert loaded.allow_network is False
    assert not hasattr(loaded, "polish")


def test_first_run_model_downloads_require_explicit_consent(tmp_path, monkeypatch) -> None:
    monkeypatch.setattr("utterleaf.config.data_dir", lambda: tmp_path)
    monkeypatch.setattr("utterleaf.config.config_path", lambda: tmp_path / "config.toml")
    monkeypatch.setattr("utterleaf.config.dictionary_path", lambda: tmp_path / "dictionary.txt")

    cfg = ensure_files()

    assert cfg.allow_network is False
    assert _parse_toml((tmp_path / "config.toml").read_text(encoding="utf-8"))[
        "allow_network"
    ] is False


@pytest.mark.parametrize("value", ['"false"', "1"])
def test_malformed_model_download_consent_fails_closed(
    tmp_path, monkeypatch, value
) -> None:
    monkeypatch.setattr("utterleaf.config.config_path", lambda: tmp_path / "config.toml")
    (tmp_path / "config.toml").write_text(
        f"allow_network = {value}\n", encoding="utf-8"
    )

    assert load().allow_network is False


def test_explicit_model_download_consent_survives_load(tmp_path, monkeypatch) -> None:
    monkeypatch.setattr("utterleaf.config.config_path", lambda: tmp_path / "config.toml")
    save(Config(allow_network=True))

    assert load().allow_network is True


def test_live_preview_defaults_off() -> None:
    cfg = Config()
    assert cfg.live_preview is False
    parsed = _parse_toml(_dump_toml(cfg))
    assert parsed["live_preview"] is False
    loaded = Config(**{k: v for k, v in parsed.items() if hasattr(Config, k)})
    assert loaded.live_preview is False


def test_unchanged_transcript_preference_survives_config_roundtrip():
    values = _parse_toml(_dump_toml(Config(text_cleanup=False)))
    assert Config(**values).text_cleanup is False


def test_markdown_output_preference_survives_config_roundtrip():
    values = _parse_toml(_dump_toml(Config(output_format="markdown")))
    assert Config(**values).output_format == "markdown"


def test_speech_end_preferences_survive_config_roundtrip():
    values = _parse_toml(_dump_toml(Config(
        speech_end_enabled=True, speech_end_pause_seconds=1.8, speech_end_insert=True)))
    loaded = Config(**values)
    assert loaded.speech_end_enabled is True
    assert loaded.speech_end_pause_seconds == 1.8
    assert loaded.speech_end_insert is True


def test_invalid_speech_end_config_fails_closed(tmp_path, monkeypatch):
    monkeypatch.setattr("utterleaf.config.config_path", lambda: tmp_path / "config.toml")
    (tmp_path / "config.toml").write_text(
        'speech_end_enabled = "true"\nspeech_end_insert = "true"\n'
        'speech_end_pause_seconds = 99\n', encoding="utf-8")
    loaded = load()
    assert loaded.speech_end_enabled is False
    assert loaded.speech_end_insert is False
    assert loaded.speech_end_pause_seconds == 1.2


@pytest.mark.parametrize("content", [
    'hotkey = "ctrl+win\n',  # truncated quote from a sync-tool partial write
    "min_seconds = fast\n",  # unquoted bare word is a parse error, not a field
])
def test_corrupt_config_is_quarantined_and_defaults_used(
    tmp_path, monkeypatch, content
) -> None:
    monkeypatch.setattr("utterleaf.config.config_path", lambda: tmp_path / "config.toml")
    target = tmp_path / "config.toml"
    target.write_text(content, encoding="utf-8")

    cfg = load()

    assert cfg.model == "small"
    assert cfg.allow_network is False
    assert not target.exists()
    quarantined = [p for p in tmp_path.iterdir() if p.name.startswith("config.toml.corrupt-")]
    assert len(quarantined) == 1
    assert quarantined[0].read_text(encoding="utf-8") == content


def test_non_utf8_config_is_quarantined_and_defaults_used(tmp_path, monkeypatch) -> None:
    monkeypatch.setattr("utterleaf.config.config_path", lambda: tmp_path / "config.toml")
    (tmp_path / "config.toml").write_bytes(b"hotkey = \xff\xfe garbage")

    cfg = load()

    assert cfg.allow_network is False
    assert any(p.name.startswith("config.toml.corrupt-") for p in tmp_path.iterdir())


@pytest.mark.parametrize("line", [
    'min_seconds = "fast"',
    "min_seconds = -5",
    "min_seconds = true",
    "max_seconds = -0.5",
    "min_seconds = nan",
    "max_seconds = inf",
])
def test_invalid_numeric_config_fails_closed(tmp_path, monkeypatch, line) -> None:
    monkeypatch.setattr("utterleaf.config.config_path", lambda: tmp_path / "config.toml")
    (tmp_path / "config.toml").write_text(line + "\n", encoding="utf-8")

    loaded = load()

    assert loaded.min_seconds == 0.35
    assert loaded.max_seconds == 0.0


def test_valid_numeric_config_survives_load(tmp_path, monkeypatch) -> None:
    monkeypatch.setattr("utterleaf.config.config_path", lambda: tmp_path / "config.toml")
    (tmp_path / "config.toml").write_text("min_seconds = 0.5\n", encoding="utf-8")

    assert load().min_seconds == 0.5


def test_first_run_does_not_enable_startup(tmp_path, monkeypatch) -> None:
    called = {"n": 0}
    monkeypatch.setattr("utterleaf.config.data_dir", lambda: tmp_path)
    monkeypatch.setattr("utterleaf.config.config_path", lambda: tmp_path / "config.toml")
    monkeypatch.setattr("utterleaf.config.dictionary_path", lambda: tmp_path / "dictionary.txt")
    monkeypatch.setattr("sys.platform", "win32")

    def fake_install():
        called["n"] += 1
        return tmp_path / "Utterleaf.vbs"

    monkeypatch.setattr("utterleaf.startup.install", fake_install)
    ensure_files()
    assert called["n"] == 0
    ensure_files()
    assert called["n"] == 0


def test_legacy_cloud_polish_keys_are_ignored(tmp_path, monkeypatch) -> None:
    monkeypatch.setattr("utterleaf.config.data_dir", lambda: tmp_path)
    monkeypatch.setattr("utterleaf.config.config_path", lambda: tmp_path / "config.toml")
    (tmp_path / "config.toml").write_text(
        'polish = "ollama"\nollama_model = "llama3.2"\nhotkey = "f8"\n',
        encoding="utf-8",
    )
    cfg = load()
    assert cfg.hotkey == "f8"
    assert not hasattr(cfg, "polish")
    assert not hasattr(cfg, "ollama_model")


def test_new_config_uses_this_os_hotkey(monkeypatch) -> None:
    monkeypatch.setattr("utterleaf.host.sys.platform", "darwin")
    assert Config().hotkey == "ctrl+shift+space"


def test_strings_with_quotes_and_paths_round_trip():
    cfg = Config(microphone='USB "Studio" \\ Input', model='C:\\models\\small', language="en\n")
    values = _parse_toml(_dump_toml(cfg))
    assert values["microphone"] == cfg.microphone
    assert values["model"] == cfg.model
    assert values["language"] == cfg.language


def test_failed_atomic_save_preserves_previous_config(tmp_path, monkeypatch):
    from pathlib import Path
    from utterleaf.config import save
    target = tmp_path / "config.toml"
    target.write_text('hotkey = "f8"', encoding="utf-8")
    monkeypatch.setattr("utterleaf.config.config_path", lambda: target)
    def fail(*_):
        raise OSError("disk unavailable")
    monkeypatch.setattr(Path, "replace", fail)
    with pytest.raises(OSError):
        save(Config())
    assert target.read_text() == 'hotkey = "f8"'
    assert list(tmp_path.iterdir()) == [target]
