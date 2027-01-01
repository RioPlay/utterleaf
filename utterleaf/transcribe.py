"""Local speech-to-text. Small on-device model; NPU or GPU if the machine has one."""

from __future__ import annotations

import logging
import threading
from dataclasses import replace
from pathlib import Path

import numpy as np

from utterleaf.clean import prepare
from utterleaf.config import Config
from utterleaf.languages import normalize_language
from utterleaf.model_presentation import model_token
from utterleaf.model_selection import resolve_model_selection
from utterleaf.transcript import Segment, Transcript, TranscriptionCancelled
from utterleaf.hardware import (
    Accelerator,
    enable_cuda_libs,
    mark_cuda_unusable,
    openvino_available,
    ov_model_id,
    pick,
)

CPU = Accelerator("cpu", "CPU", "ctranslate2", True)
from utterleaf.models import ONNX_REPOS, ensure_ct2, ensure_onnx, ensure_ov, is_onnx_model

log = logging.getLogger("utterleaf")

_engine = None
_engine_key: tuple | None = None
# Published only after a successful load. Keep this immutable so readiness
# readers never wait behind native model loading or inference.
_engine_config_key: tuple[str, str, str, str] | None = None
_lock = threading.Lock()
_infer_lock = threading.Lock()
# Set while a real paste decode is in flight so the live draft does not start another infer.
_final_requested = threading.Event()

# Drafts only the tail so a long hold cannot occupy the GPU when the user releases.
PREVIEW_SECONDS = 4.0


def _dictionary_prompt() -> str:
    try:
        from utterleaf.polish import load_vocabulary

        names = [written for _spoken, written in load_vocabulary()[:40]]
    except Exception:
        return ""
    return ", ".join(names)


def resolve_name(cfg: Config) -> str:
    return resolve_model_selection(cfg.model, cfg.language)


def _config_key(cfg: Config) -> tuple[str, str, str, str]:
    return (resolve_name(cfg), cfg.device, cfg.compute_type, normalize_language(cfg.language))


def _requested_language(cfg: Config) -> str | None:
    language = normalize_language(cfg.language)
    return None if language in {"auto", ""} else language


def engine_ready(cfg: Config) -> bool:
    """Whether the last successful load matches this request, without blocking.

    Requested preferences identify CPU fallback too; the actual backend remains
    in ``_engine_key``. This snapshot does not probe devices or open a microphone.
    """
    return _engine_config_key == _config_key(cfg)


def loaded_model_token(cfg: Config) -> str | None:
    """Snapshot matching successful-load proof without waiting on native work.

    This describes requested preferences, including a successful CPU fallback,
    not the backend or the engine retained by an already-running transcription.
    Detected replacement or preference changes invalidate this read.
    """
    loaded_key = _engine_config_key
    if loaded_key is None:
        return None
    requested_key = _config_key(cfg)
    if loaded_key != requested_key:
        return None
    token = model_token(loaded_key[0])
    if _config_key(cfg) != requested_key or _engine_config_key is not loaded_key:
        return None
    return token


import re

_YOUTUBE_OUTRO_SENTENCE = re.compile(
    r"^(?:thank you(?: so much)? for (?:watching|listening)|"
    r"thanks(?: so much)? for (?:watching|listening)|"
    r"see you (?:in the )?next (?:time|video|one)|"
    r"please subscribe|like and subscribe|subscribe|"
    r"bye[\s-]*bye|bye|subtitles by [^\n]+)$",
    re.IGNORECASE,
)


def _is_youtube_outro_text(text: str) -> bool:
    """True when every sentence in ``text`` is a known Whisper YouTube outro tick."""
    stripped = (text or "").strip()
    if not stripped:
        return False
    sentences = [s.strip(" .!?,;:-") for s in re.split(r"[.!?\n]+", stripped) if s.strip(" .!?,;:-")]
    if not sentences:
        return False
    # Require at least one unmistakable outro marker (never drop a standalone "Bye.")
    has_outro = any(
        re.search(r"for watching|for listening|see you next|subscribe|subtitles by|bye[\s-]*bye", s, re.IGNORECASE)
        for s in sentences
    )
    return has_outro and all(_YOUTUBE_OUTRO_SENTENCE.match(s) for s in sentences)


def _is_silence_hallucination(segment) -> bool:
    """Drop Whisper segments that are almost certainly silence/YouTube outro hallucinations."""
    text = getattr(segment, "text", "") or ""
    if _is_youtube_outro_text(text):
        return True
    no_speech = float(getattr(segment, "no_speech_prob", 0.0) or 0.0)
    avg_logprob = float(getattr(segment, "avg_logprob", 0.0) or 0.0)
    compression = float(getattr(segment, "compression_ratio", 0.0) or 0.0)
    if no_speech >= 0.55:
        return True
    if no_speech >= 0.40 and avg_logprob < -0.85:
        return True
    if compression >= 2.35:
        return True
    return False


class CTranslateEngine:
    def __init__(self, model) -> None:
        self.model = model

    def transcribe_segments(self, audio: np.ndarray, cfg: Config, *, cancel=None,
                            progress=None) -> Transcript:
        """Preserve model timing and words, without dictation cleanup or commands."""
        def check_cancel():
            if cancel is not None and cancel.is_set():
                raise TranscriptionCancelled("File transcription cancelled")

        check_cancel()
        while not _infer_lock.acquire(timeout=0.1):
            check_cancel()
        try:
            check_cancel()
            language = _requested_language(cfg)
            segments, info = self.model.transcribe(
                audio, language=language, vad_filter=len(audio) >= 22400,
                beam_size=5, condition_on_previous_text=False,
            )
            result = []
            for segment in segments:
                check_cancel()
                result.append(Segment(float(segment.start), float(segment.end), segment.text))
                if progress is not None:
                    progress("recognizing", min(1.0, segment.end / (len(audio) / 16000)))
            check_cancel()
            return Transcript(tuple(result), getattr(info, "language", language))
        finally:
            _infer_lock.release()

    def transcribe(self, audio: np.ndarray, cfg: Config) -> str:
        language = _requested_language(cfg)
        seconds = float(len(audio)) / 16000.0
        prompt = _dictionary_prompt()
        kwargs = {
            "language": language,
            "vad_filter": seconds >= 0.8,
            "beam_size": 5,
            "condition_on_previous_text": False,
            "no_repeat_ngram_size": 3,
            "repetition_penalty": 1.1,
            "compression_ratio_threshold": 2.1,
        }
        if prompt:
            kwargs["initial_prompt"] = prompt
        with _infer_lock:
            segments, _info = self.model.transcribe(audio, **kwargs)
            parts = [segment.text for segment in segments if not _is_silence_hallucination(segment)]
        return " ".join(part.strip() for part in parts if part and part.strip()).strip()


def request_final() -> None:
    """Stop new live drafts; a release or paste decode is about to need the engine."""
    _final_requested.set()


def clear_final() -> None:
    _final_requested.clear()


def peek_engine():
    """Cached engine, or None. Lock-free read so preview never blocks on model load."""
    return _engine


def transcribe_preview(audio: np.ndarray, cfg: Config) -> str:
    """Fast draft for the pill. Never waits on, or starts, a final decode."""
    if _final_requested.is_set():
        return ""
    if audio.size < int(16000 * 0.6):
        return ""
    limit = int(PREVIEW_SECONDS * 16000)
    if audio.size > limit:
        audio = audio[-limit:]
    engine = peek_engine()
    if not isinstance(engine, CTranslateEngine):
        return ""
    language = _requested_language(cfg)
    if not _infer_lock.acquire(blocking=False):
        return ""
    try:
        if _final_requested.is_set():
            return ""
        segments, _info = engine.model.transcribe(
            audio,
            language=language,
            vad_filter=False,
            beam_size=1,
            condition_on_previous_text=False,
        )
        parts = [segment.text for segment in segments]
    finally:
        _infer_lock.release()
    return " ".join(part.strip() for part in parts if part and part.strip()).strip()


def transcribe_stream(
    audio: np.ndarray,
    cfg: Config,
    *,
    initial_prompt: str = "",
):
    """Fast incremental word-timestamped decode for background live streaming.

    Returns ``None`` when skipped (final requested, no engine, or lock busy),
    ``[]`` for genuine silence/empty speech, or a list of ``StreamWord``.
    """
    from utterleaf.streaming import StreamWord

    if _final_requested.is_set():
        return None
    if audio.size < int(16000 * 0.35):
        return None
    # DC-removed RMS + peak check prevents clicks or DC bias from hallucinating speech.
    centered = audio - float(np.mean(audio))
    rms = float(np.sqrt(np.mean(np.square(centered, dtype=np.float32))))
    peak = float(np.max(np.abs(centered)))
    if rms < 0.003 and peak < 0.015:
        return []
    engine = peek_engine()
    if isinstance(engine, OnnxAsrEngine):
        if not _infer_lock.acquire(blocking=False):
            return None
        try:
            if _final_requested.is_set():
                return None
            return engine.stream_words(audio)
        finally:
            _infer_lock.release()
    if not isinstance(engine, CTranslateEngine):
        return None
    # Same normalization as every other decode path, so a live draft and the
    # final decode can never request different languages.
    language = _requested_language(cfg)
    if not _infer_lock.acquire(blocking=False):
        return None
    try:
        if _final_requested.is_set():
            return None
        kwargs = {
            "language": language,
            "vad_filter": audio.size >= int(16000 * 0.5),
            "beam_size": 1,
            "word_timestamps": True,
            "condition_on_previous_text": False,
            "no_repeat_ngram_size": 3,
            "repetition_penalty": 1.1,
            "compression_ratio_threshold": 2.1,
        }
        dict_hint = _dictionary_prompt().strip()
        prompt_parts = [p for p in (dict_hint, initial_prompt.strip()) if p]
        if prompt_parts:
            kwargs["initial_prompt"] = " ".join(prompt_parts)
        segments, _info = engine.model.transcribe(audio, **kwargs)
        words: list[StreamWord] = []
        for segment in segments:
            if _final_requested.is_set():
                return None
            if _is_silence_hallucination(segment):
                continue
            seg_words = getattr(segment, "words", None)
            if seg_words:
                for w in seg_words:
                    tok = getattr(w, "word", "") or ""
                    if tok.strip():
                        words.append(StreamWord(tok.strip(), float(w.start), float(w.end)))
        return words
    finally:
        _infer_lock.release()


def _tokens_to_stream_words(tokens, timestamps, end_timestamps, duration: float):
    """Group SentencePiece subword tokens and timestamps into whole StreamWord items."""
    from utterleaf.streaming import StreamWord

    if not tokens or not timestamps:
        return []
    words: list[StreamWord] = []
    cur_text = ""
    cur_start = 0.0
    cur_end = 0.0
    n = min(len(tokens), len(timestamps))
    ends = end_timestamps if end_timestamps and len(end_timestamps) >= n else None
    for i in range(n):
        raw_tok = str(tokens[i] or "")
        if not raw_tok:
            continue
        ts = max(0.0, float(timestamps[i]))
        te = float(ends[i]) if ends is not None else (
            float(timestamps[i + 1]) if i + 1 < n else max(ts + 0.08, duration)
        )
        te = max(ts, min(te, duration + 0.1))
        starts_word = raw_tok.startswith((" ", "\u2581"))
        piece = raw_tok.lstrip(" \u2581")
        if not piece:
            continue
        if starts_word or not cur_text:
            if cur_text:
                words.append(StreamWord(cur_text, cur_start, cur_end))
            cur_text = piece
            cur_start = ts
            cur_end = te
        else:
            cur_text += piece
            cur_end = max(cur_end, te)
    if cur_text:
        words.append(StreamWord(cur_text, cur_start, cur_end))
    return words


class OnnxAsrEngine:
    """Offline ONNX Runtime ASR engine (NVIDIA Parakeet TDT v2 / v3, CC-BY-4.0)."""

    def __init__(self, model) -> None:
        self.model = model
        self.ts_model = model.with_timestamps()

    def transcribe(self, audio: np.ndarray, cfg: Config) -> str:  # noqa: ARG002
        buf = np.ascontiguousarray(audio, dtype=np.float32)
        if buf.size == 0:
            return ""
        centered = buf - float(np.mean(buf))
        rms = float(np.sqrt(np.mean(np.square(centered, dtype=np.float32))))
        peak = float(np.max(np.abs(centered)))
        if rms < 0.002 and peak < 0.01:
            return ""
        with _infer_lock:
            result = self.model.recognize(buf, sample_rate=16000)
        text = str(result or "").strip()
        return "" if _is_youtube_outro_text(text) else text

    def stream_words(self, audio: np.ndarray):
        buf = np.ascontiguousarray(audio, dtype=np.float32)
        duration = float(len(buf)) / 16000.0
        res = self.ts_model.recognize(buf, sample_rate=16000)
        tokens = getattr(res, "tokens", None) or []
        timestamps = getattr(res, "timestamps", None) or []
        end_timestamps = getattr(res, "end_timestamps", None)
        return _tokens_to_stream_words(tokens, timestamps, end_timestamps, duration)

    def transcribe_segments(self, audio: np.ndarray, cfg: Config, *, cancel=None,
                            progress=None) -> Transcript:
        def check_cancel():
            if cancel is not None and cancel.is_set():
                raise TranscriptionCancelled("File transcription cancelled")

        check_cancel()
        while not _infer_lock.acquire(timeout=0.1):
            check_cancel()
        try:
            check_cancel()
            buf = np.ascontiguousarray(audio, dtype=np.float32)
            duration = float(len(buf)) / 16000.0
            text = str(self.model.recognize(buf, sample_rate=16000) or "").strip()
            check_cancel()
            if progress is not None:
                progress("recognizing", 1.0)
            segs = (Segment(0.0, duration, text),) if text else ()
            lang = None if cfg.language.lower() in {"auto", ""} else cfg.language
            return Transcript(segs, lang)
        finally:
            _infer_lock.release()


def _load_onnx(cfg: Config) -> OnnxAsrEngine:
    import onnx_asr

    name = resolve_name(cfg).lower()
    model_id, _repo = ONNX_REPOS[name]
    path = ensure_onnx(name, allow_network=cfg.allow_network)
    # Dynamic INT8 Conformer-TDT ops have no CUDA kernels in ONNX Runtime —
    # forcing CUDAExecutionProvider inserts 700+ CPU<->GPU Memcpy nodes and runs
    # slower than CPU. CPUExecutionProvider runs Parakeet 0.6B INT8 at ~18-20x
    # real time with zero VRAM and no CUDA DLL dependencies.
    providers = ["CPUExecutionProvider"]
    log.info("Loading ONNX %s (%s) on %s from %s", name, model_id, providers[0], path.name)
    model = onnx_asr.load_model(model_id, path=str(path), quantization="int8", providers=providers)
    return OnnxAsrEngine(model)


class OpenVinoEngine:
    def __init__(self, pipe) -> None:
        self.pipe = pipe

    def transcribe(self, audio: np.ndarray, cfg: Config) -> str:
        kwargs: dict = {}
        language = _requested_language(cfg)
        if language is not None:
            kwargs["language"] = language
        result = self.pipe.generate(np.ascontiguousarray(audio, dtype=np.float32), **kwargs)
        if isinstance(result, str):
            return result.strip()
        texts = getattr(result, "texts", None)
        if texts:
            return " ".join(str(part).strip() for part in texts if str(part).strip())
        return str(result).strip()


def _ct2_device(accel: Accelerator, cfg: Config) -> tuple[str, str]:
    device = "cuda" if accel.kind == "gpu" else "cpu"
    compute = cfg.compute_type
    if compute == "auto":
        compute = "float16" if device == "cuda" else "int8"
    return device, compute


def _ov_device(accel: Accelerator) -> str:
    return "NPU" if accel.kind == "npu" else "GPU"


def _load_openvino(cfg: Config, accel: Accelerator):
    import openvino_genai as ov_genai

    name = resolve_name(cfg)
    repo = ov_model_id(name)
    if repo is None:
        raise RuntimeError(f"no OpenVINO model for {name}")
    path = ensure_ov(repo, allow_network=cfg.allow_network)
    ov_device = _ov_device(accel)
    log.info("Loading OpenVINO %s on %s from %s", name, ov_device, path)
    return OpenVinoEngine(ov_genai.WhisperPipeline(str(path), ov_device))


def _load_ctranslate(cfg: Config, accel: Accelerator):
    from faster_whisper import WhisperModel

    if accel.kind == "gpu":
        enable_cuda_libs()
    name = resolve_name(cfg)
    path = ensure_ct2(name, allow_network=cfg.allow_network)
    device, compute = _ct2_device(accel, cfg)
    log.info("Loading Whisper %s on %s/%s from %s", name, device, compute, path)
    return CTranslateEngine(
        WhisperModel(str(path), device=device, compute_type=compute, local_files_only=True)
    )


def download_weights(cfg: Config) -> list[Path]:
    """Fetch any missing weights into the app model folder. Only network use."""
    name = resolve_name(cfg)
    if is_onnx_model(name):
        return [ensure_onnx(name, allow_network=True)]
    saved = [ensure_ct2(name, allow_network=True)]
    repo = ov_model_id(name)
    if repo is not None and openvino_available():
        saved.append(ensure_ov(repo, allow_network=True))
    return saved


def reset_engine() -> None:
    global _engine, _engine_key, _engine_config_key
    with _lock:
        _engine_config_key = None
        _engine = None
        _engine_key = None


def _reset_engine() -> None:
    reset_engine()


def _cuda_runtime_error(exc: BaseException) -> bool:
    text = str(exc).lower()
    return any(token in text for token in ("cublas", "cudnn", "cuda", "nvrtc"))


def load_model(cfg: Config, accel: Accelerator | None = None):
    """Load (or reuse) the local engine. Downloads once if the cache is empty."""
    global _engine, _engine_key, _engine_config_key
    cfg = replace(cfg)
    config_key = _config_key(cfg)
    name = config_key[0]
    with _lock:
        if (
            _engine is not None
            and _engine_config_key == config_key
            and (accel is None or _engine_key == (name, accel.kind, accel.backend))
        ):
            return _engine
        # Clear before hardware selection or loading: either can fail, and a
        # failed replacement must not leave an older model marked ready.
        _engine_config_key = None
        if is_onnx_model(name):
            key = (name, "onnx", "onnx")
            if _engine is not None and _engine_key == key:
                _engine_config_key = config_key
                return _engine
            _engine = _load_onnx(cfg)
            _engine_key = key
            _engine_config_key = config_key
            return _engine
        chosen = accel or pick(cfg)
        try:
            if chosen.backend == "openvino":
                _engine = _load_openvino(cfg, chosen)
            else:
                _engine = _load_ctranslate(cfg, chosen)
        except Exception:
            if chosen.kind == "cpu":
                raise
            log.exception("Accelerator load failed; falling back to CPU")
            if chosen.kind == "gpu" and chosen.backend == "ctranslate2":
                mark_cuda_unusable()
            chosen = CPU
            _engine = _load_ctranslate(cfg, chosen)
        _engine_key = (name, chosen.kind, chosen.backend)
        _engine_config_key = config_key
        return _engine


def transcribe(audio: np.ndarray, cfg: Config) -> str:
    if audio.size == 0:
        return ""
    request_final()
    try:
        audio = prepare(audio, mode=getattr(cfg, "denoise", "auto"))
        try:
            return load_model(cfg).transcribe(audio, cfg)
        except RuntimeError as exc:
            if not _cuda_runtime_error(exc):
                raise
            log.warning("GPU failed (%s); retrying on CPU", exc)
            mark_cuda_unusable()
            _reset_engine()
            return load_model(cfg, CPU).transcribe(audio, cfg)
    finally:
        clear_final()
