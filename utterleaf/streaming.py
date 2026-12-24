"""Deterministic LocalAgreement-2 incremental speech recognition committer.

Confirmed raw words are accumulated in memory while recording and joined with
the final uncommitted tail on release so the single authoritative ``polish()``
pipeline formats the complete utterance consistently (vocabulary, snippets,
commands, corrections, Markdown, code style, and edit receipts).
"""

from __future__ import annotations

from dataclasses import dataclass
import math

SAMPLE_RATE = 16000


@dataclass(frozen=True)
class StreamWord:
    """One word hypothesis with timestamps relative to its decoded window."""

    text: str
    start: float
    end: float


def _norm(token: str) -> str:
    return token.strip(".,!?;:\"'()[]{}—–-").lower()


_ABBREV_ENDINGS = frozenset({
    "mr.", "mrs.", "ms.", "dr.", "prof.", "sr.", "jr.", "st.", "vs.",
    "etc.", "e.g.", "i.e.", "u.s.", "u.k.", "a.m.", "p.m.", "no.", "fig.",
})


def _ends_sentence(token: str) -> bool:
    t = (token or "").strip().rstrip("\"'”’)]}")
    if not t or t.endswith("..."):
        return False
    if t[-1] in "!?":
        return True
    if t[-1] == ".":
        low = t.lower()
        if low in _ABBREV_ENDINGS:
            return False
        # Avoid single-letter initials like "J." or version tokens like "v1."
        if len(low) <= 2 and low[0].isalpha():
            return False
        return True
    return False


class StreamCommitter:
    """Incrementally confirms stable raw words while preserving full sentence context.

    Uses LocalAgreement-2 with absolute-time deduplication and strict monotonic
    progress. ``anchor_sample`` tracks the committed audio cursor, while
    ``decode_start_sample`` stays anchored at the start of the current sentence
    (advancing on sentence boundaries or after ``max_context_seconds``) so ASR
    models always see the full sentence's acoustic and grammatical context.
    """

    def __init__(
        self,
        *,
        holdback_seconds: float = 0.18,
        max_context_seconds: float = 10.0,
        context_keep_seconds: float = 3.5,
    ) -> None:
        self.anchor_sample: int = 0
        self.decode_start_sample: int = 0
        self.committed_words: list[str] = []
        self._committed_ends: list[float] = []
        self._committed_before_decode_start: int = 0
        self.last_committed_end_sec: float = 0.0
        self.fell_behind: bool = False
        self._holdback_seconds = holdback_seconds
        self._max_context_seconds = max_context_seconds
        self._context_keep_seconds = context_keep_seconds
        self._prev_hyp: list[StreamWord] = []
        self._prev_window_start: int = -1

    @property
    def has_committed(self) -> bool:
        return bool(self.committed_words) and not self.fell_behind

    @property
    def raw_committed(self) -> str:
        return " ".join(self.committed_words)

    def context_prompt(self, base_prompt: str = "") -> str:
        """Build a bounded rolling prompt combining dictionary hints and recent words."""
        parts = []
        if base_prompt.strip():
            parts.append(base_prompt.strip())
        if self.committed_words:
            parts.append(" ".join(self.committed_words[-14:]))
        return " ".join(parts).strip()

    def _strip_already_committed(
        self,
        words: list[StreamWord],
        window_start_sample: int,
        window_start_sec: float,
    ) -> list[StreamWord]:
        """Drop words already committed in the current sentence window plus boundary echoes.

        In sentence-anchored mode, the ASR window starts at ``decode_start_sample`` so
        it literally contains the words already committed in the current sentence.
        Exact lexical prefix alignment against those sentence words is immune to 80ms
        TDT frame-timestamp jitter while preserving intentional repeats ("very very").
        """
        if not words or not self.committed_words:
            return words

        # 1. Sentence-anchored lexical alignment (immune to frame-quantized timestamp drift).
        if abs(window_start_sample - self.decode_start_sample) <= 160:
            sent_committed = self.committed_words[self._committed_before_decode_start :]
            if sent_committed:
                sc_norm = [_norm(t) for t in sent_committed]
                w_norm = [_norm(w.text) for w in words]
                n = len(sc_norm)
                if len(w_norm) >= n and w_norm[:n] == sc_norm:
                    return words[n:]
                # If ASR revised an earlier word in the sentence (e.g. split a contraction),
                # locate the trailing 2-3 word anchor near position n within time tolerance.
                for anchor_len in (3, 2, 1):
                    if n >= anchor_len:
                        needle = sc_norm[-anchor_len:]
                        if not any(needle):
                            continue
                        lo = max(0, n - anchor_len - 3)
                        hi = min(len(w_norm) - anchor_len, n - anchor_len + 3)
                        for pos in range(lo, hi + 1):
                            if w_norm[pos : pos + anchor_len] == needle:
                                end_idx = pos + anchor_len
                                abs_s = window_start_sec + words[pos].start
                                if abs_s <= self.last_committed_end_sec + 0.35:
                                    return words[end_idx:]

        # 2. Fallback: timestamp-based stripping + boundary echo dedup (when window moved).
        skipped = 0
        while skipped < len(words):
            w = words[skipped]
            abs_s = window_start_sec + w.start
            abs_e = window_start_sec + w.end
            mid = 0.5 * (abs_s + abs_e)
            if abs_e <= self.last_committed_end_sec + 0.04 and mid <= self.last_committed_end_sec:
                skipped += 1
            else:
                break
        rem = words[skipped:]
        if not rem:
            return rem

        overlap_cutoff = (
            self.last_committed_end_sec - 0.02 if skipped > 0 else self.last_committed_end_sec + 0.12
        )
        for overlap in (2, 1):
            if len(rem) >= overlap and len(self.committed_words) >= overlap:
                if window_start_sec + rem[overlap - 1].start > overlap_cutoff:
                    continue
                tail = [_norm(w) for w in self.committed_words[-overlap:]]
                head = [_norm(w.text) for w in rem[:overlap]]
                if tail == head and any(tail):
                    return rem[overlap:]
        return rem

    @staticmethod
    def _validate_words(
        words: list[StreamWord], window_duration: float
    ) -> list[StreamWord]:
        valid: list[StreamWord] = []
        max_end = max(0.0, float(window_duration)) + 0.25
        prev_start = -0.01
        for w in words:
            tok = (w.text or "").strip()
            if not tok:
                continue
            s, e = float(w.start), float(w.end)
            if not (math.isfinite(s) and math.isfinite(e)):
                continue
            if s < 0.0 or e < s or e > max_end or s < prev_start - 0.05:
                continue
            valid.append(StreamWord(tok, s, e))
            prev_start = s
        return valid

    def feed(
        self,
        words: list[StreamWord] | None,
        window_start_sample: int,
        window_duration: float,
    ) -> str:
        """Process one streaming decode pass and return newly confirmed raw words.

        Pass ``words=None`` when inference was skipped (lock busy); pass ``[]``
        when inference genuinely returned no speech.
        """
        if self.fell_behind:
            return ""
        # Detect silent audio gap if capture outran the live memory buffer past uncommitted audio.
        if window_start_sample > self.anchor_sample + int(0.15 * SAMPLE_RATE):
            self.fell_behind = True
            self._prev_hyp = []
            return ""
        if words is None:
            return ""

        window_start_sec = window_start_sample / SAMPLE_RATE
        cleaned = self._validate_words(words, window_duration)
        cleaned = self._strip_already_committed(cleaned, window_start_sample, window_start_sec)
        if not cleaned:
            self._prev_hyp = []
            self._prev_window_start = window_start_sample
            return ""

        # Tolerate <=10ms resample rounding jitter when decode_start_sample stays fixed.
        if self._prev_window_start < 0 or abs(self._prev_window_start - window_start_sample) > 160:
            self._prev_hyp = cleaned
            self._prev_window_start = window_start_sample
            return ""

        safe_end = max(0.0, window_duration - self._holdback_seconds)
        limit = min(len(self._prev_hyp), len(cleaned))
        matched = 0
        while matched < limit:
            a = self._prev_hyp[matched]
            b = cleaned[matched]
            if _norm(a.text) != _norm(b.text):
                break
            if b.end > safe_end:
                break
            matched += 1

        # Hold back the final word unless the speaker has paused >= 0.35s.
        if matched == len(cleaned) and matched > 0:
            if window_duration - cleaned[-1].end < 0.35:
                matched -= 1

        if matched <= 0:
            self._prev_hyp = cleaned
            return ""

        confirmed = cleaned[:matched]
        unconfirmed = cleaned[matched:]
        abs_end_sec = window_start_sec + confirmed[-1].end
        advance_sec = max(0.0, confirmed[-1].end - 0.04)
        new_anchor = window_start_sample + int(round(advance_sec * SAMPLE_RATE))
        # Require forward anchor progress so zero-length words never loop.
        if new_anchor <= self.anchor_sample:
            self._prev_hyp = cleaned
            return ""

        self.anchor_sample = new_anchor
        self.last_committed_end_sec = max(self.last_committed_end_sec, abs_end_sec)
        tokens = [w.text for w in confirmed]
        self.committed_words.extend(tokens)
        self._committed_ends.extend(window_start_sec + w.end for w in confirmed)

        # Advance decode_start_sample ONLY at sentence boundaries or when a single
        # uninterrupted sentence exceeds max_context_seconds; otherwise keep the full
        # sentence in view so ASR maintains prosodic & grammatical context.
        sent_idx = -1
        for idx, w in enumerate(confirmed):
            if _ends_sentence(w.text):
                sent_idx = idx
        if sent_idx >= 0:
            sent_end_sec = window_start_sec + confirmed[sent_idx].end
            new_decode_start = int(round(max(0.0, sent_end_sec - 0.04) * SAMPLE_RATE))
            if new_decode_start > self.decode_start_sample:
                self.decode_start_sample = new_decode_start
                self._committed_before_decode_start = len(self.committed_words) - (
                    len(confirmed) - 1 - sent_idx
                )
            self._prev_hyp = []
            self._prev_window_start = -1
        elif (
            self.last_committed_end_sec - (self.decode_start_sample / SAMPLE_RATE)
            > self._max_context_seconds
        ):
            target_sec = max(0.0, self.last_committed_end_sec - self._context_keep_seconds)
            new_decode_start = int(round(target_sec * SAMPLE_RATE))
            if new_decode_start > self.decode_start_sample:
                self.decode_start_sample = new_decode_start
                self._committed_before_decode_start = sum(
                    1 for end_t in self._committed_ends if end_t <= target_sec + 0.04
                )
            self._prev_hyp = []
            self._prev_window_start = -1
        else:
            # Stay anchored at the start of the current sentence and carry over the
            # unconfirmed tail so the next tick confirms faster without a cold pass.
            self._prev_hyp = unconfirmed
            self._prev_window_start = window_start_sample
        return " ".join(tokens)

    def combine_raw(self, raw_tail: str, *, from_decode_start: bool = False) -> str:
        """Join confirmed raw prefix with the final decoded tail for single-pass polish."""
        tail = (raw_tail or "").strip()
        prefix_words = (
            self.committed_words[: self._committed_before_decode_start]
            if from_decode_start
            else self.committed_words
        )
        if not prefix_words:
            return tail
        if not tail:
            return self.raw_committed

        tail_words = tail.split()
        # Strip a 1-2 word anchor-boundary echo if present.
        for overlap in (2, 1):
            if len(tail_words) >= overlap and len(prefix_words) >= overlap:
                left = [_norm(w) for w in prefix_words[-overlap:]]
                right = [_norm(w) for w in tail_words[:overlap]]
                if left == right and any(left):
                    tail_words = tail_words[overlap:]
                    break
        if not tail_words:
            return " ".join(prefix_words)
        return " ".join(prefix_words) + " " + " ".join(tail_words)


_LIVE_FILLERS = frozenset({"um", "uh", "er", "ah", "hmm", "uhm", "umm"})


def _open_sentence_prefix(already_typed: str) -> str:
    """Return the trailing unclosed sentence from already-typed text, or ''."""
    import re

    if not already_typed:
        return ""
    if re.search(r"[.!?][\"'\)\]]*\s*$", already_typed):
        return ""
    parts = re.split(r"(?:[.!?]\s+|\n+)", already_typed)
    return parts[-1].strip() if parts else ""


def _fix_live_question_marks(chunk: str, already_typed: str, *, finalize: bool) -> str:
    """Upgrade '.' to '?' (or append '?' on finalize) when a live sentence is a question."""
    import re
    from utterleaf.polish import looks_like_question

    if not chunk:
        return chunk
    prefix = _open_sentence_prefix(already_typed)
    pieces = re.split(r"([.!?]\s+|\n+)", chunk)
    out: list[str] = []
    for idx, piece in enumerate(pieces):
        if not piece:
            continue
        if re.fullmatch(r"[.!?]\s+|\n+", piece):
            if piece.startswith(".") and out:
                full = (prefix + " " + out[-1]).strip() if len(out) == 1 and prefix else out[-1]
                if looks_like_question(full):
                    piece = "?" + piece[1:]
                prefix = ""
            elif not piece.startswith("\n"):
                prefix = ""
            else:
                prefix = ""
            out.append(piece)
            continue
        is_last = idx == len(pieces) - 1 or all(not p for p in pieces[idx + 1 :])
        if is_last:
            full = (prefix + " " + piece).strip() if not out and prefix else piece
            if piece.endswith(".") and not piece.endswith("...") and looks_like_question(full):
                piece = piece[:-1] + "?"
            elif finalize and piece[-1] not in ".!?:\n" and looks_like_question(full):
                piece += "?"
        out.append(piece)
    return "".join(out)


_COMMON_LOWER_WORDS = frozenset({
    "the", "a", "an", "and", "or", "but", "so", "because", "if", "when", "while",
    "that", "this", "these", "those", "it", "its", "it's", "is", "are", "was", "were",
    "be", "been", "being", "to", "of", "in", "on", "at", "for", "with", "from", "by",
    "as", "about", "into", "like", "you", "you're", "you've", "we", "we're", "they",
    "they're", "he", "she", "my", "your", "our", "their", "his", "her", "not", "no",
    "yes", "yeah", "well", "just", "really", "very", "also", "actually", "basically",
    "pretty", "kind", "sort", "maybe", "probably", "definitely", "honestly", "right",
    "then", "now", "here", "there", "where", "what", "which", "who", "how", "why",
    "can", "could", "would", "should", "will", "do", "does", "did", "have", "has",
    "had", "work", "works", "working", "fix", "make", "going", "getting", "looking",
    "trying", "saying", "thinking", "want", "need", "know", "think", "see", "get",
    "go", "come", "take", "give", "use", "let", "even", "still", "already", "always",
    "never", "only", "more", "most", "some", "any", "all", "every", "each", "other",
    "another", "much", "many", "few", "little", "good", "great", "better", "best",
    "bad", "new", "old", "first", "last", "next", "same", "different", "sure", "fine",
    "okay", "ok",
})


def _capitalize_after_sentence_breaks(text: str, *, start_of_sentence: bool) -> str:
    """Capitalize the start of each new sentence inside ``text``."""
    import re

    if not text:
        return text
    if start_of_sentence and text[0].islower():
        text = text[0].upper() + text[1:]
    return re.sub(
        r"([.!?]\s+|\n+)([a-z])",
        lambda m: m.group(1) + m.group(2).upper(),
        text,
    )


_COMMAND_START_PREFIXES = (
    "snippet",
    "scratch",
    "camel",
    "pascal",
    "snake",
    "kebab",
    "screaming snake",
    "make a bullet",
    "make a bulleted",
    "make a bolded",
    "make a numbered",
    "make a list",
    "make this",
    "make it",
    "as a bullet",
    "as a bulleted",
    "as a bolded",
    "as a numbered",
    "heading one",
    "heading two",
    "heading three",
    "heading 1",
    "heading 2",
    "heading 3",
)


def looks_like_command_start(
    text: str,
    *,
    snippets: dict[str, str] | None = None,
) -> bool:
    """Return True when the first confirmed words of a take look like a voice command or snippet.

    Used by live typing to defer command takes until release so full-take polish,
    snippet expansion, casing conversion, lists, and edit receipts execute intact.
    """
    words = [_norm(w) for w in (text or "").split()]
    words = [w for w in words if w]
    if not words:
        return False
    joined = " ".join(words)
    for prefix in _COMMAND_START_PREFIXES:
        if joined == prefix or joined.startswith(prefix + " ") or prefix.startswith(joined + " "):
            return True
    if snippets:
        for trigger in snippets:
            t_norm = " ".join(w for w in (_norm(x) for x in trigger.split()) if w)
            if not t_norm:
                continue
            if joined == t_norm or joined.startswith(t_norm + " ") or t_norm.startswith(joined + " "):
                return True
    return False


def format_live_chunk(
    raw_chunk: str,
    already_typed: str,
    *,
    remove_fillers: bool = True,
    text_cleanup: bool = True,
    leading_space: bool = False,
    vocab: list[tuple[str, str]] | None = None,
) -> str:
    """Format a newly confirmed streaming chunk for real-time live typing."""
    import re
    from utterleaf.polish import DICTATION_FIXES, _apply_vocabulary, _spoken_punct

    tokens: list[str] = []
    for raw in (raw_chunk or "").split():
        tok = re.sub(r"\bi('(?:m|ve|ll|d))?\b", lambda m: "I" + (m.group(1) or ""), raw)
        if remove_fillers and text_cleanup and _norm(tok) in _LIVE_FILLERS:
            continue
        tokens.append(tok)
    if not tokens:
        return ""
    chunk = " ".join(tokens)
    if text_cleanup:
        chunk = _spoken_punct(chunk)
        for pattern, repl in DICTATION_FIXES:
            chunk = re.sub(
                pattern,
                lambda m, r=repl: r[:1].upper() + r[1:] if m.group(0)[:1].isupper() else r,
                chunk,
                flags=re.IGNORECASE,
            )
        if vocab:
            chunk = _apply_vocabulary(chunk, vocab)
    chunk = re.sub(r"\s+([,.;:!?])", r"\1", chunk)
    chunk = re.sub(r"([.!?])([A-Za-z])", r"\1 \2", chunk)

    starts_sentence = not already_typed or bool(
        re.search(r"(?:[.!?][\"'\)\]]*\s*|\n)$", already_typed)
    )
    if starts_sentence:
        chunk = _capitalize_after_sentence_breaks(chunk, start_of_sentence=True)
    else:
        # Mid-sentence continuation: lowercase only common non-proper words that ASR
        # may falsely capitalize after a window shift, while preserving proper nouns
        # like "Parakeet", "Windows", or "Python".
        first = chunk.split(" ", 1)[0]
        if (
            len(first) > 1
            and first[0].isupper()
            and first[1].islower()
            and _norm(first) in _COMMON_LOWER_WORDS
        ):
            chunk = first[0].lower() + chunk[1:]
        chunk = _capitalize_after_sentence_breaks(chunk, start_of_sentence=False)

    chunk = _fix_live_question_marks(chunk, already_typed, finalize=False)

    needs_space = False
    if already_typed:
        if not already_typed[-1].isspace() and chunk[0] not in ",.;:!?)]}":
            needs_space = True
    elif leading_space and chunk[0] not in ",.;:!?)]}":
        needs_space = True
    return (" " if needs_space else "") + chunk


def reconcile_live_tail(tail_text: str, already_typed: str) -> str:
    """Format only the remaining final tail after live typing has delivered a prefix.

    Supports both short tail decodes and full-sentence context decodes (stripping
    the already-typed prefix of the current sentence via exact suffix-prefix match
    or bounded anchor alignment, and preserving sentence casing and final punctuation).
    """
    import re
    from utterleaf.polish import looks_like_question

    tail = (tail_text or "").strip()
    if not tail:
        if already_typed and already_typed.rstrip()[-1:] not in {"", ".", "!", "?", ":", "\n"}:
            open_sent = _open_sentence_prefix(already_typed)
            if looks_like_question(open_sent):
                return "?"
        return ""
    if not already_typed:
        return _fix_live_question_marks(
            _capitalize_after_sentence_breaks(tail, start_of_sentence=True),
            "",
            finalize=True,
        )

    typed_words = already_typed.split()
    tail_words = tail.split()
    typed_norm = [_norm(w) for w in typed_words]
    tail_norm = [_norm(w) for w in tail_words]

    # 1. Longest exact suffix-prefix overlap (handles full-sentence context decodes!).
    matched_len = 0
    max_overlap = min(len(typed_norm), len(tail_norm), 48)
    for overlap in range(max_overlap, 0, -1):
        if typed_norm[-overlap:] == tail_norm[:overlap] and any(typed_norm[-overlap:]):
            matched_len = overlap
            break

    # 2. If polish slightly edited an earlier word in the open sentence (e.g. removed a
    # filler or fixed a contraction), find the trailing 2-3 word anchor inside the open
    # sentence prefix of tail_words so we never re-type already-delivered words.
    if matched_len < 2:
        open_words = _open_sentence_prefix(already_typed).split()
        search_limit = min(len(tail_norm), len(open_words) + 6)
        found = 0
        for anchor_len in (3, 2):
            if len(typed_norm) >= anchor_len and search_limit >= anchor_len:
                needle = typed_norm[-anchor_len:]
                if any(needle):
                    for pos in range(search_limit - anchor_len, -1, -1):
                        if tail_norm[pos : pos + anchor_len] == needle:
                            found = pos + anchor_len
                            break
            if found:
                matched_len = found
                break

    tail_words = tail_words[matched_len:]
    if not tail_words:
        if already_typed.rstrip()[-1:] not in {"", ".", "!", "?", ":", "\n"}:
            open_sent = _open_sentence_prefix(already_typed)
            if looks_like_question(open_sent):
                return "?"
            if tail[-1] in ".!?":
                return tail[-1]
        return ""

    starts_sentence = bool(re.search(r"(?:[.!?][\"'\)\]]*\s*|\n)$", already_typed))
    if not starts_sentence:
        first = tail_words[0]
        if (
            len(first) > 1
            and first[0].isupper()
            and first[1].islower()
            and _norm(first) in _COMMON_LOWER_WORDS
        ):
            tail_words[0] = first[0].lower() + first[1:]

    joined = " ".join(tail_words)
    joined = re.sub(r"\s+([,.;:!?])", r"\1", joined)
    joined = re.sub(r"([.!?])([A-Za-z])", r"\1 \2", joined)
    joined = _capitalize_after_sentence_breaks(joined, start_of_sentence=starts_sentence)
    joined = _fix_live_question_marks(joined, already_typed, finalize=True)
    needs_space = not already_typed[-1].isspace() and joined[0] not in ",.;:!?)]}"
    return (" " if needs_space else "") + joined
