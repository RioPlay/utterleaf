"""Tests for the ONNX Parakeet TDT v2/v3 model catalog, setup inspection, and engine."""

from __future__ import annotations

from types import SimpleNamespace
import numpy as np

from utterleaf import config, model_setup, models, transcribe
from utterleaf.config import Config


def test_onnx_model_catalog_and_inspection(tmp_path, monkeypatch) -> None:
    monkeypatch.setattr(config, "data_dir", lambda: tmp_path)

    assert models.is_onnx_model("parakeet-v2")
    assert models.is_onnx_model("parakeet-v3")
    assert not models.is_onnx_model("small")

    # Wrong backend is unsupported; onnx backend starts missing.
    assert model_setup.inspect_model("parakeet-v2", "ctranslate2").state == "unsupported"
    status = model_setup.inspect_model("parakeet-v2", "onnx")
    assert status.state == "missing"
    assert set(status.missing) == set(models.ONNX_REQUIRED_FILES)

    # Partial files -> incomplete.
    dest = models.onnx_dir("parakeet-v2")
    dest.mkdir(parents=True, exist_ok=True)
    (dest / "config.json").write_text('{"model_type": "nemo-conformer-tdt"}', encoding="utf-8")
    assert model_setup.inspect_model("parakeet-v2", "onnx").state == "incomplete"

    # All required files valid -> installed.
    for filename in models.ONNX_REQUIRED_FILES:
        if filename == "config.json":
            continue
        (dest / filename).write_bytes(b"ok")
    assert model_setup.inspect_model("parakeet-v2", "onnx").state == "installed"
    assert models.onnx_ready(dest)
    lines = models.status_lines("parakeet-v2", None)
    assert any("onnx-parakeet-v2: ready" in line for line in lines)


def test_onnx_tokens_to_stream_words_groups_sentencepiece() -> None:
    words = transcribe._tokens_to_stream_words(
        ["▁Hel", "lo", ",", "▁world", "!"],
        [0.0, 0.12, 0.25, 0.40, 0.65],
        [0.12, 0.25, 0.30, 0.65, 0.72],
        duration=0.80,
    )
    assert [w.text for w in words] == ["Hello,", "world!"]
    assert words[0].start == 0.0 and words[0].end == 0.30
    assert words[1].start == 0.40 and words[1].end == 0.72


def test_onnx_asr_engine_transcribe_and_stream(monkeypatch) -> None:
    class FakeTsModel:
        def recognize(self, audio, sample_rate=16000):  # noqa: ARG002
            return SimpleNamespace(
                text="Hello world.",
                tokens=["▁Hello", "▁world", "."],
                timestamps=[0.05, 0.30, 0.55],
                end_timestamps=[0.28, 0.55, 0.62],
            )

    class FakeModel:
        def with_timestamps(self):
            return FakeTsModel()

        def recognize(self, audio, sample_rate=16000):  # noqa: ARG002
            return "Hello world."

    engine = transcribe.OnnxAsrEngine(FakeModel())
    audio = (0.1 * np.sin(np.linspace(0, 2 * np.pi * 440, 16000))).astype(np.float32)
    cfg = Config(model="parakeet-v2")

    assert engine.transcribe(audio, cfg) == "Hello world."
    tr = engine.transcribe_segments(audio, cfg)
    assert len(tr.segments) == 1 and tr.segments[0].text == "Hello world."

    monkeypatch.setattr(transcribe, "_engine", engine)
    transcribe.clear_final()
    stream_words = transcribe.transcribe_stream(audio, cfg)
    assert [w.text for w in stream_words] == ["Hello", "world."]


def test_onnx_rejects_incompatible_post_013_config(tmp_path, monkeypatch) -> None:
    monkeypatch.setattr(config, "data_dir", lambda: tmp_path)
    dest = models.onnx_dir("parakeet-v2")
    dest.mkdir(parents=True, exist_ok=True)
    for filename in models.ONNX_REQUIRED_FILES:
        (dest / filename).write_bytes(b"ok")
    (dest / "config.json").write_text(
        '{"model_type": "nemo-conformer-tdt", "max_audio_samples": 6399999}',
        encoding="utf-8",
    )
    assert not models.onnx_config_compatible(dest)
    assert not models.onnx_ready(dest)
    status = model_setup.inspect_model("parakeet-v2", "onnx")
    assert status.state == "incomplete"
    assert set(status.missing) == set(models.ONNX_REQUIRED_FILES)


def test_onnx_transcribe_suppresses_pure_silence() -> None:
    called = []

    class FakeModel:
        def with_timestamps(self):
            return self

        def recognize(self, audio, sample_rate=16000):  # noqa: ARG002
            called.append(True)
            return "Thank you."

    engine = transcribe.OnnxAsrEngine(FakeModel())
    out = engine.transcribe(np.zeros(32000, dtype=np.float32), Config(model="parakeet-v3"))
    assert out == ""
    assert not called


def test_temporary_hub_online_lifts_and_restores_offline_flags(monkeypatch) -> None:
    import os
    import sys
    from types import ModuleType
    from utterleaf.offline import stay_offline

    fake_const = ModuleType("huggingface_hub.constants")
    fake_const.HF_HUB_OFFLINE = False
    monkeypatch.setitem(sys.modules, "huggingface_hub.constants", fake_const)

    stay_offline()
    assert os.environ["HF_HUB_OFFLINE"] == "1"
    assert fake_const.HF_HUB_OFFLINE is True

    with models._temporary_hub_online():
        assert "HF_HUB_OFFLINE" not in os.environ
        assert fake_const.HF_HUB_OFFLINE is False

    assert os.environ["HF_HUB_OFFLINE"] == "1"
    assert fake_const.HF_HUB_OFFLINE is True


def test_file_transcription_accepts_onnx_engine(tmp_path, monkeypatch) -> None:
    import wave
    from utterleaf.file_transcription import transcribe_file

    wav = tmp_path / "sample.wav"
    pcm = (0.2 * 32767 * np.sin(np.linspace(0, 2 * np.pi * 440, 16000))).astype(np.int16)
    with wave.open(str(wav), "wb") as handle:
        handle.setnchannels(1)
        handle.setsampwidth(2)
        handle.setframerate(16000)
        handle.writeframes(pcm.tobytes())

    class FakeModel:
        def with_timestamps(self):
            return self

        def recognize(self, audio, sample_rate=16000):  # noqa: ARG002
            return "Parakeet file transcript."

    monkeypatch.setattr("utterleaf.transcribe.load_model", lambda *_a, **_k: transcribe.OnnxAsrEngine(FakeModel()))
    result = transcribe_file(wav, Config(model="parakeet-v2", allow_network=False))
    assert [seg.text for seg in result.segments] == ["Parakeet file transcript."]
