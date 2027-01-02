"""Short, whisper-quiet tactile cues rendered as WAV data, played off the caller thread."""

from __future__ import annotations

import logging
import sys
import threading

log = logging.getLogger("utterleaf")

_TONE_CACHE: dict[str, bytes] = {}
_TONE_FILES: dict[str, str] = {}
_TONE_FREQS = {"start": 440, "stop": 330, "ok": 490, "err": 220, "lock": 520}

# Ultra-short, soft dampened percussive taps (freq_hz, duration_ms, volume, decay).
# No loud sci-fi pitch sweeps; keeps cues subtle and unobtrusive.
_CUE_PROFILES: dict[str, tuple[tuple[float, int, float, float], ...]] = {
    "start": ((460.0, 26, 0.07, 9.0),),
    "stop": ((340.0, 24, 0.06, 10.0),),
    "lock": ((460.0, 22, 0.06, 10.0), (580.0, 26, 0.06, 9.0)),
    "ok": ((520.0, 20, 0.04, 12.0),),
    "err": ((240.0, 45, 0.08, 7.0),),
}


def tone_wav(
    freq: float,
    duration_ms: int = 28,
    sample_rate: int = 22050,
    *,
    volume: float = 0.07,
    decay: float = 9.0,
) -> bytes:
    """Render a soft, exponentially dampened sine tap with click-free attack/release."""
    import io
    import math
    import struct
    import wave

    n = max(1, int(sample_rate * duration_ms / 1000))
    attack = max(1, int(sample_rate * 0.003))
    release = max(1, int(sample_rate * 0.006))
    amplitude = volume * 32767
    samples = bytearray()
    for i in range(n):
        t = i / max(1, n - 1)
        env = min(i / attack, (n - 1 - i) / release, 1.0) * math.exp(-decay * t)
        value = int(max(-32767, min(32767, amplitude * env * math.sin(2.0 * math.pi * freq * i / sample_rate))))
        samples += struct.pack("<h", value)
    buf = io.BytesIO()
    with wave.open(buf, "wb") as wav:
        wav.setnchannels(1)
        wav.setsampwidth(2)
        wav.setframerate(sample_rate)
        wav.writeframes(bytes(samples))
    return buf.getvalue()


def cue_wav(kind: str, sample_rate: int = 22050) -> bytes:
    """Render a named status cue as a mono 16-bit WAV buffer."""
    profile = _CUE_PROFILES.get(kind)
    if not profile:
        return tone_wav(_TONE_FREQS.get(kind, 420), sample_rate=sample_rate)
    if len(profile) == 1:
        freq, dur, vol, decay = profile[0]
        return tone_wav(freq, duration_ms=dur, sample_rate=sample_rate, volume=vol, decay=decay)
    import io
    import wave

    gap = b"\x00\x00" * int(sample_rate * 0.022)
    pcm_parts: list[bytes] = []
    for idx, (freq, dur, vol, decay) in enumerate(profile):
        if idx > 0:
            pcm_parts.append(gap)
        part_wav = tone_wav(freq, duration_ms=dur, sample_rate=sample_rate, volume=vol, decay=decay)
        with wave.open(io.BytesIO(part_wav), "rb") as w:
            pcm_parts.append(w.readframes(w.getnframes()))
    buf = io.BytesIO()
    with wave.open(buf, "wb") as wav:
        wav.setnchannels(1)
        wav.setsampwidth(2)
        wav.setframerate(sample_rate)
        wav.writeframes(b"".join(pcm_parts))
    return buf.getvalue()


def audio_player() -> list[str] | None:
    """Command prefix that plays a WAV path, or None when the box has no player."""
    import shutil

    if sys.platform == "darwin":
        found = shutil.which("afplay")
        return [found] if found else None
    for name, args in (("paplay", []), ("aplay", ["-q"]), ("play", ["-q"])):
        found = shutil.which(name)
        if found:
            return [found, *args]
    return None


def _tone_file(kind: str) -> str:
    """WAV on disk for players that cannot read stdin. Written once per kind, atomically."""
    import os
    import tempfile
    from pathlib import Path

    path = _TONE_FILES.get(kind)
    if path is not None and Path(path).is_file():
        return path
    dest = Path(tempfile.gettempdir()) / f"utterleaf-{kind}.wav"
    tmp = dest.with_suffix(f".{os.getpid()}.wav")
    tmp.write_bytes(cue_wav(kind))
    os.replace(tmp, dest)
    _TONE_FILES[kind] = str(dest)
    return str(dest)


def _beep_sync(kind: str) -> None:
    if sys.platform == "win32":
        try:
            import winsound

            data = _TONE_CACHE.get(kind)
            if data is None:
                data = cue_wav(kind)
                _TONE_CACHE[kind] = data
            # Windows winsound forbids combining SND_MEMORY with SND_ASYNC.
            # This already runs on a dedicated daemon worker thread.
            winsound.PlaySound(data, winsound.SND_MEMORY | winsound.SND_NODEFAULT)
            return
        except Exception:
            log.debug("winsound beep failed", exc_info=True)
    else:
        player = audio_player()
        if player is not None:
            try:
                import subprocess

                subprocess.Popen(
                    [*player, _tone_file(kind)],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
                return
            except Exception:
                log.debug("Beep player failed", exc_info=True)
    if sys.stderr is not None:
        sys.stderr.write("\a")
        sys.stderr.flush()


def beep(kind: str, enabled: bool) -> None:
    if not enabled:
        return
    threading.Thread(target=_beep_sync, args=(kind,), daemon=True).start()
