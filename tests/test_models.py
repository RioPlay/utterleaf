from pathlib import Path

import pytest

from utterleaf.models import ct2_ready, ensure_ct2, ensure_ov, ov_ready, status_lines


def test_ct2_ready_needs_bin_and_config(tmp_path: Path) -> None:
    dest = tmp_path / "m"
    dest.mkdir()
    assert not ct2_ready(dest)
    (dest / "model.bin").write_bytes(b"x")
    assert not ct2_ready(dest)
    (dest / "config.json").write_text("{}")
    assert ct2_ready(dest)


def test_ct2_ready_rejects_empty_files(tmp_path: Path) -> None:
    dest = tmp_path / "m"
    dest.mkdir()
    (dest / "model.bin").write_bytes(b"")
    (dest / "config.json").write_text("{}")
    assert not ct2_ready(dest)
    (dest / "model.bin").write_bytes(b"x")
    (dest / "config.json").write_bytes(b"")
    assert not ct2_ready(dest)


def test_ov_ready_needs_xml(tmp_path: Path) -> None:
    dest = tmp_path / "ov"
    dest.mkdir()
    assert not ov_ready(dest)
    (dest / "openvino_model.xml").write_text("<net/>")
    assert ov_ready(dest)


def test_ensure_ct2_uses_local_cache(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("utterleaf.models.models_dir", lambda: tmp_path)
    dest = tmp_path / "faster-whisper-tiny.en"
    dest.mkdir()
    (dest / "model.bin").write_bytes(b"x")
    (dest / "config.json").write_text("{}")

    def fail(*_args, **_kwargs):
        raise AssertionError("must not download when the model is already local")

    monkeypatch.setattr("faster_whisper.utils.download_model", fail)
    assert ensure_ct2("tiny.en", allow_network=True) == dest


def test_ensure_ct2_offline_missing_raises(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr("utterleaf.models.models_dir", lambda: tmp_path)
    monkeypatch.setattr(
        "faster_whisper.utils.download_model",
        lambda *_args, **_kwargs: pytest.fail("offline CT2 lookup attempted a download"),
    )
    with pytest.raises(RuntimeError, match="Settings.*Model & installation"):
        ensure_ct2("tiny.en", allow_network=False)
    assert not (tmp_path / "faster-whisper-tiny.en").exists()


def test_ensure_ct2_rejects_names_that_escape_the_cache(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr("utterleaf.models.models_dir", lambda: tmp_path)
    monkeypatch.setattr(
        "faster_whisper.utils.download_model",
        lambda *_args, **_kwargs: pytest.fail("invalid identifier attempted a download"),
    )
    for bad in ("..\\..\\..\\evil", "../../evil", "a/b", ".hidden", "-dash", "", "x" * 65):
        with pytest.raises(ValueError, match="Unsupported model identifier"):
            ensure_ct2(bad, allow_network=False)
    assert list(tmp_path.iterdir()) == []


def test_ensure_openvino_offline_missing_raises(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr("utterleaf.models.models_dir", lambda: tmp_path)
    monkeypatch.setattr(
        "huggingface_hub.snapshot_download",
        lambda *_args, **_kwargs: pytest.fail("offline OpenVINO lookup attempted a download"),
    )
    with pytest.raises(RuntimeError, match="Settings.*Model & installation"):
        ensure_ov("openai/whisper-tiny.en", allow_network=False)
    assert not (tmp_path / "OpenVINO--whisper-tiny.en").exists()


def test_missing_model_status_requires_explicit_install(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr("utterleaf.models.models_dir", lambda: tmp_path)

    lines = status_lines("tiny.en", "openai/whisper-tiny.en")

    assert lines[1].endswith("missing (install from Settings)")
    assert lines[2].endswith("missing (install from Settings if selected)")
    assert all("first use" not in line for line in lines)
