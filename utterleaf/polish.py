"""Turn raw dictation into text that is ready to send."""

from __future__ import annotations

import re
from dataclasses import dataclass
from pathlib import Path

from utterleaf.config import atomic_write_text, dictionary_path
from utterleaf.snippets import match_snippet


FILLERS = (
    r"\b(?:um+|uh+|er+|ah+|hmm+|huh+|mm+|mhm)\b",
    r"\byou know\b",
    r"\bi guess\b",
    r"\bbasically\b",
    r"\blet me see\b",
    r"\blet's see\b",
)

SPOKEN_PUNCT = (
    (r"\bquestion mark\b", "?"),
    (r"\bexclamation (?:point|mark)\b", "!"),
    (r"(?<!\ba )(?<!\bthe )(?<!\bthis )\bperiod\b", "."),
    (r"\bfull stop\b", "."),
    (r"\bcomma\b", ","),
    (r"\bcolon\b", ":"),
    (r"\bsemicolon\b", ";"),
    (r"\bopen (?:paren|parenthesis|bracket)\b", "("),
    (r"\bclose (?:paren|parenthesis|bracket)\b", ")"),
)

HALLUCINATION_TAIL = re.compile(
    r"(?:(?<=[.!?])|,)\s*(?:(?:"
    r"thank you(?: so much)?(?: for watching| for listening)?|"
    r"thanks(?: so much)?(?: for watching| for listening)?|"
    r"see you (?:in the )?next (?:time|video|one)|"
    r"please subscribe|like and subscribe|subscribe|"
    r"bye[\s-]*bye"
    r")[.!?\s,]*)+$",
    re.IGNORECASE,
)
HALLUCINATION_STANDALONE = re.compile(
    r"^\s*(?:(?:"
    r"thank you(?: so much)? for (?:watching|listening)|"
    r"thanks(?: so much)? for (?:watching|listening)|"
    r"see you (?:in the )?next (?:time|video|one)|"
    r"please subscribe|like and subscribe|subtitles by [^\n]+|"
    r"bye[\s-]*bye"
    r")[.!?\s,]*)+$",
    re.IGNORECASE,
)

CORRECTION_MARKERS = (
    r"\bno wait\b",
    r"\bwait no\b",
    r"\bwait,? wait\b",
    r", sorry,",
    r"\bscratch that\b",
    r"\bforget that\b",
    r"\bno no\b",
    r"\bi mean\b",
    r"\bor rather\b",
    r"\bactually wait\b",
)

COMMANDS = (
    ("scratch that", "discard"),
    ("delete that", "discard"),
    ("new paragraph", "paragraph"),
    ("new line", "newline"),
    ("make this shorter", "shorter"),
    ("make it shorter", "shorter"),
    ("make this more professional", "professional"),
    ("make it more professional", "professional"),
    ("make this a numbered list", "numbered"),
    ("make this a bulleted list", "bullets"),
    ("make this a bolded list", "bullets"),
    ("make this a bullet list", "bullets"),
    ("make this a list", "bullets"),
    ("as a numbered list", "numbered"),
    ("as a bulleted list", "bullets"),
    ("as a bolded list", "bullets"),
    ("make a numbered list", "numbered"),
    ("make a bulleted list", "bullets"),
    ("make a bolded list", "bullets"),
    ("make a bullet list", "bullets"),
    ("make a list", "bullets"),
)

# Shown in Settings so voice commands are discoverable without the README.
COMMAND_HINT = (
    "Voice commands: scratch that · new line / new paragraph · "
    "make this shorter · make it more professional · make a list of …"
)

CONTRACTIONS = (
    (r"\bgonna\b", "going to"),
    (r"\bwanna\b", "want to"),
    (r"\bgotta\b", "have to"),
    (r"\bkinda\b", "kind of"),
    (r"\byeah\b", "yes"),
    (r"\byep\b", "yes"),
    (r"\bnope\b", "no"),
    (r"\bidk\b", "I do not know"),
    (r"\bbtw\b", "by the way"),
    (r"\bcan't\b", "cannot"),
    (r"\bwon't\b", "will not"),
    (r"\bdon't\b", "do not"),
    (r"\bisn't\b", "is not"),
    (r"\baren't\b", "are not"),
    (r"\bwasn't\b", "was not"),
    (r"\bweren't\b", "were not"),
    (r"\bhaven't\b", "have not"),
    (r"\bhasn't\b", "has not"),
    (r"\bhadn't\b", "had not"),
    (r"\bi'm\b", "I am"),
    (r"\bi've\b", "I have"),
    (r"\bi'll\b", "I will"),
    (r"\bi'd\b", "I would"),
    (r"\bwe're\b", "we are"),
    (r"\bthey're\b", "they are"),
    (r"\bit's\b", "it is"),
    (r"\bthat's\b", "that is"),
)

HEDGES = (
    r"\bi think\b",
    r"\bi feel like\b",
    r"\bi just\b",
    r"\bjust\b",
    r"\bprobably\b",
    r"\bmaybe\b",
    r"\bkind of\b",
    r"\bsort of\b",
    r"\ba little bit\b",
    r"\bto be honest\b",
    r"\bif that makes sense\b",
)

CODE_HINTS = (
    "code",
    "cursor",
    "vscode",
    "devenv",
    "pycharm",
    "idea",
    "goland",
    "webstorm",
    "nvim",
    "vim",
    "emacs",
    "terminal",
    "powershell",
    "windows terminal",
    "wt",
    "cmd",
    "iterm",
    "alacritty",
    "kitty",
    "gnome-terminal",
    "konsole",
)

EMAIL_HINTS = ("outlook", "thunderbird", "mail", "gmail", "mailbox")
CHAT_HINTS = ("slack", "discord", "teams", "telegram", "whatsapp", "signal", "messages")


@dataclass
class PolishResult:
    text: str
    command: str | None = None
    command_only: bool = False
    discarded: bool = False


def load_vocabulary(path: Path | None = None) -> list[tuple[str, str]]:
    path = path or dictionary_path()
    if not path.exists():
        return []
    pairs: list[tuple[str, str]] = []
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        spoken, written = line.split("=", 1)
        spoken, written = spoken.strip(), written.strip()
        if spoken and written:
            pairs.append((spoken, written))
    pairs.sort(key=lambda item: len(item[0]), reverse=True)
    return pairs


def dictionary_text() -> str:
    path = dictionary_path()
    if not path.exists():
        return ""
    return path.read_text(encoding="utf-8")


def save_dictionary(text: str) -> Path:
    return atomic_write_text(dictionary_path(), text)


def _collapse(text: str) -> str:
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    text = re.sub(r"[ \t]+", " ", text)
    text = re.sub(r"\n{3,}", "\n\n", text)
    text = re.sub(r" +([,.;:!?])", r"\1", text)
    text = re.sub(r"([,.;:!?]){2,}", r"\1", text)
    return text.strip(" \t")


def _remove_fillers(text: str) -> str:
    for pattern in FILLERS:
        text = re.sub(rf",?\s*{pattern}\s*,?", " ", text, flags=re.IGNORECASE)
    # Discourse "like" only: " , like, " or leading "Like, "
    text = re.sub(r"(?:,|\s)\s*like\s*,", ",", text, flags=re.IGNORECASE)
    text = re.sub(r"^\s*like,\s*", "", text, flags=re.IGNORECASE)
    text = re.sub(r"^\s*(?:okay|ok|so|alright)[, ]+", "", text, flags=re.IGNORECASE)
    text = re.sub(r",\s*right\??\s*$", "", text, flags=re.IGNORECASE)
    return _collapse(text)


def _spoken_punct(text: str) -> str:
    for pattern, repl in SPOKEN_PUNCT:
        text = re.sub(pattern, repl, text, flags=re.IGNORECASE)
    text = re.sub(r"\s+([.,!?:;)\]])", r"\1", text)
    text = re.sub(r"([(\[])\s+", r"\1", text)
    return _collapse(text)


DICTATION_FIXES = (
    (r"\bim\b", "I'm"),
    (r"\bive\b", "I've"),
    (r"\bdont\b", "don't"),
    (r"\bdoesnt\b", "doesn't"),
    (r"\bdidnt\b", "didn't"),
    (r"\bcant\b", "can't"),
    (r"\bwont\b", "won't"),
    (r"\bisnt\b", "isn't"),
    (r"\barent\b", "aren't"),
    (r"\bwasnt\b", "wasn't"),
    (r"\bwerent\b", "weren't"),
    (r"\bhasnt\b", "hasn't"),
    (r"\bhavent\b", "haven't"),
    (r"\bhadnt\b", "hadn't"),
    (r"\bwouldnt\b", "wouldn't"),
    (r"\bcouldnt\b", "couldn't"),
    (r"\bshouldnt\b", "shouldn't"),
    (r"\bthats\b", "that's"),
    (r"\bwhats\b", "what's"),
    (r"\bwheres\b", "where's"),
    (r"\btheres\b", "there's"),
    (r"\bheres\b", "here's"),
    (r"\byoure\b", "you're"),
    (r"\btheyre\b", "they're"),
    (r"\blets\b", "let's"),
)

QUESTION_START = re.compile(
    r"^(what|what's|whats|who|who's|where|where's|wheres|when|when's|why|why's|how|how's|"
    r"is|isn't|are|aren't|am|was|wasn't|were|weren't|do|don't|does|doesn't|did|didn't|"
    r"can|can't|could|couldn't|would|wouldn't|should|shouldn't|will|won't|have|haven't|has|hasn't|had|hadn't)\b",
    re.IGNORECASE,
)

_QUESTION_LEAD_IN = re.compile(
    r"^(?:(?:by the way|quick question|real quick|just curious|wait a second|hold on|"
    r"so|wait|hey|well|okay|ok|actually|also|and|but|or|anyway|anyways|honestly|"
    r"seriously|like|then|now)\b[\s,:-]*)+",
    re.IGNORECASE,
)
_QUESTION_TAG_END = re.compile(
    r"(?:,\s*(?:right|correct|huh|isn't it|aren't they|aren't we|aren't you|wasn't it|"
    r"weren't they|don't you(?: think)?|doesn't it|didn't it|didn't you|can't we|can't you|"
    r"couldn't we|shouldn't we|shouldn't it|wouldn't it|wouldn't you|won't it|is it|are they|"
    r"do you think|does that make sense|make sense|what do you think|how about you|what about you)"
    r"|\bor what)$",
    re.IGNORECASE,
)
_QUESTION_WH_AUX = re.compile(
    r"^(?:(?:what's|whats|who's|whos|where's|wheres|when's|whens|why's|whys|how's|hows)\b(?!\s+more\b)"
    r"|(?:what|who|whom|whose|which|where|when|why|how)\s+"
    r"(?:is|are|am|was|were|do|does|did|don't|doesn't|didn't|can|can't|could|couldn't|"
    r"would|wouldn't|should|shouldn't|will|won't|shall|have|has|had|haven't|hasn't|hadn't|"
    r"about|if|else|next|kind|type|sort|time|version|model|the)\b"
    r"|(?:what|which|whose)\s+(?!a\b|an\b)(?:[\w'-]+\s+){1,3}"
    r"(?:is|isn't|are|aren't|was|wasn't|were|weren't|do|don't|does|doesn't|did|didn't|"
    r"can|can't|could|couldn't|would|wouldn't|should|shouldn't|will|won't|have|haven't|has|hasn't|had|hadn't)\b"
    r"|how\s+(?:many|much|long|far|often|fast|slow|big|small|old|soon|close|come)\b"
    r"|why\s+(?:not|though|so|this|that|me|him|her|them|us)\b"
    r"|who\s+(?:else|knows|cares|made|wrote|built|sent|called|asked|wants|needs)\b"
    r"|(?:what|who|where|when|why|how|which one|what else|what now|how so|why not)$)",
    re.IGNORECASE,
)
_QUESTION_STRICT_AUX = re.compile(
    r"^(?:(?:is|isn't|are|aren't|am|was|wasn't|were|weren't|does|doesn't|did|didn't|"
    r"can|can't|could|couldn't|would|wouldn't|should|shouldn't|has|hasn't)\s+"
    r"(?:i|you|we|they|he|she|it|this|that|these|those|there|anyone|anybody|someone|"
    r"somebody|everyone|everybody|anything|something|nothing|the|a|an|my|your|our|their|his|her)\b"
    r"|(?:do|don't|will|won't|have|haven't|had|hadn't)\s+"
    r"(?:i|you|we|they|he|she|it|this|that|these|those|there|anyone|anybody|someone|"
    r"somebody|anything|something)\b)",
    re.IGNORECASE,
)
_QUESTION_CLEFT_GUARD = re.compile(
    r"^(?:what|where|when)\s+(?:i|we|you|he|she|they)\b",
    re.IGNORECASE,
)


def looks_like_question(sentence: str) -> bool:
    """Return True when a single English sentence has clear interrogative syntax."""
    s = (sentence or "").strip().rstrip(".!?:\"'()[] ").strip()
    if not s:
        return False
    if _QUESTION_TAG_END.search(s):
        return True
    body = _QUESTION_LEAD_IN.sub("", s).strip()
    if not body:
        return False
    if _QUESTION_CLEFT_GUARD.match(body):
        return False
    if _QUESTION_WH_AUX.match(body):
        return True
    if _QUESTION_STRICT_AUX.match(body):
        return True
    return False

# Spoken expansions for acronyms that have a word pronunciation. Applied after
# letter runs are merged. The names dictionary is the user's permanent home for
# more of these ("sequel = SQL" etc.); this list covers the near-universal ones.
ACRONYM_FIXES = (
    (r"\bmy\s+sequel\b", "MySQL"),
    (r"\bsequel\s+server\b", "SQL Server"),
    (r"\bsequel\b", "SQL"),
)

# "s q l" -> "SQL", "ls dash l a" -> "ls -la" in one pass. Runs of 2-6 spoken
# letters (or letter/symbol mixes) merge together: pure letters uppercased like
# an acronym, runs with a symbol token keep spoken case (shell commands, paths).
# Normal words are never single letters, so false positives need someone
# literally dictating isolated tokens in a row — which is what we want to catch.
_SPOKEN_SYMBOLS = {
    "dash": "-",
    "minus": "-",
    "dot": ".",
    "slash": "/",
    "underscore": "_",
    "pipe": "|",
    "equals": "=",
    "star": "*",
    "percent": "%",
    "tilde": "~",
}
_RUN_TOKEN = r"[A-Za-z]|" + "|".join(_SPOKEN_SYMBOLS)
_LETTER_RUN = re.compile(
    # Treat apostrophes as part of the surrounding word. Otherwise the
    # ``s a`` in ``there's a`` is mistaken for an acronym and becomes ``SA``.
    rf"(?<![\w'’])(?:{_RUN_TOKEN})(?:[ \t]+(?:{_RUN_TOKEN})){{1,11}}(?![\w'’])",
    re.IGNORECASE,
)


def _merge_letter_runs(text: str) -> str:
    def merge(match: re.Match) -> str:
        tokens = match.group(0).lower().split()
        if any(token in _SPOKEN_SYMBOLS for token in tokens):
            # Command/path run: keep spoken case, symbols attach to what follows.
            out = ""
            previous_symbol = False
            for token in tokens:
                if token in _SPOKEN_SYMBOLS:
                    if out and not previous_symbol:
                        out += " "
                    out += _SPOKEN_SYMBOLS[token]
                    previous_symbol = True
                else:
                    out += token
                    previous_symbol = False
            return out
        return "".join(token.upper() for token in tokens)

    return _LETTER_RUN.sub(merge, text)


def _merge_acronyms(text: str) -> str:
    text = _merge_letter_runs(text)
    for pattern, repl in ACRONYM_FIXES:
        text = re.sub(pattern, repl, text, flags=re.IGNORECASE)
    return text


def _fix_pronouns(text: str) -> str:
    return re.sub(r"\bi\b", "I", text)


def _light_grammar(text: str) -> str:
    for pattern, repl in DICTATION_FIXES:
        text = re.sub(pattern, repl, text, flags=re.IGNORECASE)
    return text


def _tidy_spacing(text: str) -> str:
    text = _collapse(text)
    # Whisper can omit the separator before a quoted sentence opening. Treat
    # curly quotes by direction; infer straight-quote direction from the
    # balanced quote count so ``"Done."Then`` becomes ``"Done." Then``.
    def quote_spacing(match: re.Match) -> str:
        punctuation, quote = match.group(1), match.group(2)
        if quote in "“‘":
            return f"{punctuation} {quote}"
        if quote in "”’":
            return f"{punctuation}{quote} "
        opening = text[:match.start()].count(quote) % 2 == 0
        return f"{punctuation} {quote}" if opening else f"{punctuation}{quote} "

    text = re.sub(r"([.!?])([\"'“‘”’])(?=[A-Za-z])", quote_spacing, text)
    text = re.sub(r"([.!?])([A-Za-z])", r"\1 \2", text)
    text = re.sub(r"\s+([,.;:!?])", r"\1", text)
    return _collapse(text)


def _layout_sentence_spacing(text: str) -> str:
    """Conservatively repair likely prose joins in layout-command text.

    Layout paths preserve filenames and identifiers that ordinary prose cleanup
    historically rewrites. Recognize common capitalized sentence openings while
    excluding technical syntax and common member-access roots. Unmarked text
    such as ``wrong.Maybe`` can also be an identifier: that ambiguity cannot be
    resolved from spelling alone. Code/literal modes bypass this heuristic.
    """
    starters = r"(?:I|Maybe|Whatever|The|This|That|It|We|You|They|There|What|Why|How|But|And|So|Now)"
    boundary = re.compile(rf"(?<=[a-z])[.!?](?={starters}\b)")
    member_roots = {"object", "obj", "self", "cls", "super", "module", "package",
                    "namespace", "member", "class", "instance", "config", "data"}
    def repair(match):
        token = match.group()
        if any(char in token for char in "`/@\\_:()[]"):
            return token
        root = token.split(".", 1)[0].lstrip("\"'“‘").lower()
        if root in member_roots:
            return token
        # Preserve dotted chains containing an unrecognized component (domains,
        # extensions, versions, members), but allow wrong.Maybe.It and a final dot.
        if any(not re.match(rf"{starters}\b", part)
               for part in token.rstrip(".!?\"'”’").split(".")[1:]):
            return token
        return boundary.sub(lambda mark: mark.group() + " ", token)
    return re.sub(r"`[^`]*`|\S+", repair, text)


def stitch_to_previous(previous: str, incoming: str) -> str:
    """Insert this take after the last one as a new sentence, with a space."""
    incoming = (incoming or "").strip()
    if not incoming:
        return incoming
    if incoming[0].islower():
        incoming = incoming[0].upper() + incoming[1:]
    previous = previous or ""
    prev = previous.rstrip()
    if not prev:
        return incoming
    if "\n" in previous[len(prev):] or "\r" in previous[len(prev):]:
        return incoming
    if prev.rstrip("\"'’”)]").endswith((".", "!", "?", ":")):
        return ("" if previous[-1:].isspace() else " ") + incoming
    return ". " + incoming


def _strip_hallucinations(text: str) -> str:
    if HALLUCINATION_STANDALONE.match(text):
        return ""
    cleaned = HALLUCINATION_TAIL.sub("", text).strip(" \t")
    return cleaned if cleaned.strip() else text


def _quoted_at(text: str, position: int) -> bool:
    """Recognize command references in quotes, without treating contractions as quotes."""
    closing = None
    for index, char in enumerate(text[:position]):
        if closing:
            if char == closing:
                closing = None
        elif char in {"'", "’"} and index and text[index - 1].isalnum():
            continue
        elif char in {'"', "'", "“", "‘", "`"}:
            closing = {"“": "”", "‘": "’"}.get(char, char)
    return closing is not None


def _command_reference_at(text: str, position: int) -> bool:
    return _quoted_at(text, position) or bool(re.search(
        r"\b(?:say|said|saying|phrase|words?|command|called|means?)\s*[:;,]?\s*$",
        text[:position], re.IGNORECASE))


def _inline_breaks(text: str) -> str:
    """Replace exact standalone break commands, retaining original quote context."""
    pieces: list[str] = []
    cursor = 0
    for match in re.finditer(r"\bnew[ \t]+(?P<kind>line|paragraph)\b", text, re.IGNORECASE):
        if _command_reference_at(text, match.start()):
            continue
        # Require a complete sentence or physical line, never an ordinary phrase
        # such as "a new line of business" or "Cats new line Dogs".
        if not re.search(r"(?:^|[.!?\r\n])[ \t]*$", text[:match.start()]):
            continue
        tail = re.match(r"[ \t]*(?:[.!?]+(?=[ \t\r\n]|$)|(?=[\r\n]|$))", text[match.end():])
        if tail is None:
            continue
        start = match.start()
        while start > cursor and text[start - 1].isspace():
            start -= 1
        end = match.end() + tail.end()
        while end < len(text) and text[end].isspace():
            end += 1
        pieces.extend((text[cursor:start], "\n\n" if match.group("kind").lower() == "paragraph" else "\n"))
        cursor = end
    pieces.append(text[cursor:])
    return "".join(pieces)


def _apply_corrections(text: str) -> str:
    # Repeated word: "the the" -> "the"
    text = re.sub(r"\b(\w+)(?:\s+\1)+\b",
                  lambda m: m.group(0) if m.group(1).lower() in _SPOKEN_SYMBOLS else m.group(1),
                  text, flags=re.IGNORECASE)
    others = [marker for marker in CORRECTION_MARKERS if marker != r"\bi mean\b"]
    matches = [m for m in re.finditer("|".join(others), text, flags=re.IGNORECASE)
               if not _command_reference_at(text, m.start())]
    if matches:
        kept = text[matches[-1].end():].strip(" ,;:-")
        if kept:
            text = kept
    # "I mean" is a correction only when there is text on both sides.
    match = re.search(r"\bi mean\b", text, flags=re.IGNORECASE)
    if match and not _quoted_at(text, match.start()):
        before = text[: match.start()].strip(" ,;:-")
        after = text[match.end() :].strip(" ,;:-")
        if before and after:
            return after
    return text


def _apply_vocabulary(text: str, vocab: list[tuple[str, str]]) -> str:
    if not vocab:
        return text
    lookup = {spoken.casefold(): written for spoken, written in vocab if spoken}
    if not lookup:
        return text
    ordered = sorted(lookup, key=len, reverse=True)
    pattern = re.compile(
        r"\b(?:" + "|".join(re.escape(term) for term in ordered) + r")\b",
        flags=re.IGNORECASE,
    )
    return pattern.sub(lambda m: lookup[m.group(0).casefold()], text)


_CASING_WHOLE_TAKE = re.compile(
    r"^(?P<style>camel|pascal|snake|kebab|screaming\s+snake)\s+case[:,\s]+(?P<words>[A-Za-z0-9]+(?:[ \t]+[A-Za-z0-9]+){1,7})\s*[.!?]*$",
    re.IGNORECASE,
)
_CASING_STOPWORDS = frozenset({"for", "in", "of", "on", "to", "with", "from", "is", "are", "was", "were", "and", "or"})


def _match_casing_command(text: str) -> str | None:
    match = _CASING_WHOLE_TAKE.match(text.strip())
    if match is None:
        return None
    parts = match.group("words").split()
    if len(parts) < 2 or parts[0].lower() in _CASING_STOPWORDS:
        return None
    style = " ".join(match.group("style").lower().split())
    if style == "camel":
        return parts[0].lower() + "".join(p.capitalize() for p in parts[1:])
    if style == "pascal":
        return "".join(p.capitalize() for p in parts)
    if style == "snake":
        return "_".join(p.lower() for p in parts)
    if style == "screaming snake":
        return "_".join(p.upper() for p in parts)
    if style == "kebab":
        return "-".join(p.lower() for p in parts)
    return None


_INLINE_CORRECT = re.compile(
    r"(?P<sep>(?:[,.;:!?]\s*|\s+))correct\s+(?P<old>.+?)\s+to\s+(?P<new>.+?)\s*[.!?]*$",
    re.IGNORECASE,
)
_CORRECT_INTENT = re.compile(
    r"\b(?:to|need to|want to|going to|trying to|should|must|will|can|please)\s*$",
    re.IGNORECASE,
)


def _apply_inline_correct(text: str) -> str:
    match = _INLINE_CORRECT.search(text)
    if match is None:
        return text
    prefix = text[: match.start()].rstrip()
    if not prefix or _command_reference_at(text, match.start(0) + len(match.group("sep"))):
        return text
    if _CORRECT_INTENT.search(prefix):
        return text
    old = match.group("old").strip(" ,.;:!?\"'")
    new = match.group("new").strip(" ,.;:!?\"'")
    if not old or not new:
        return text
    hits = list(re.finditer(rf"\b{re.escape(old)}\b", prefix, flags=re.IGNORECASE))
    if not hits:
        return text
    last = hits[-1]
    return prefix[: last.start()] + new + prefix[last.end() :]


def _split_command(text: str) -> tuple[str, str | None]:
    original = text
    scratch = re.match(r"^scratch(?:\s*,\s*|\s+)that\b", text, re.IGNORECASE)
    if scratch:
        tail = text[scratch.end():]
        if not tail.strip(" \t.!?,:;"):
            return "", "discard"
        if re.match(r"\s*[,;:.!?]\s*\S", tail):
            return tail.lstrip(" \t,;:.!?"), "replace"
    # Whisper normally adds sentence punctuation, including to command-only takes.
    text = text.rstrip(" .!?:;")
    lowered = text.lower().strip()
    for phrase, name in sorted(COMMANDS, key=lambda item: len(item[0]), reverse=True):
        if lowered == phrase:
            return "", name
        if lowered.endswith(phrase):
            start = len(lowered) - len(phrase)
            if _command_reference_at(text, start):
                continue
            if start and lowered[start - 1].isalnum():
                continue
            body = text[: len(text) - len(phrase)].rstrip(" ,.;:-")
            body = re.sub(r"\bas$", "", body, flags=re.IGNORECASE).strip(" ,.;:-")
            return body, name
        if phrase.startswith(("make a list", "make a numbered", "make a bullet", "make a bulleted")):
            for glue in (" of ", " "):
                prefix = phrase + glue
                if lowered.startswith(prefix):
                    return text[len(prefix) :].strip(" ,.;:-"), name
    return original, None


LIST_REQUEST = re.compile(
    r"\b(?:please\s+)?make(?:\s+(?:this|it))?\s+a\s+"
    r"(?:(?P<style>bulleted|bullet|bolded|numbered)\s+)?list\b(?:\s+of\b)?",
    re.IGNORECASE,
)

_HEADING_LEVELS = {"one": 1, "two": 2, "three": 3, "four": 4, "five": 5, "six": 6}
HEADING_REQUEST = re.compile(
    r"^(?:make\s+(?:this\s+)?a\s+|markdown\s+)?heading(?:\s+(?:level\s+)?)?"
    r"(?P<level>[1-6]|one|two|three|four|five|six)\s*(?:[:,-]\s*|titled\s+|\s+)(?P<text>.+)$",
    re.IGNORECASE,
)


def _list_request_is_command(text: str, request: re.Match[str]) -> bool:
    """Avoid turning a sentence about making a list into a list command."""
    if _quoted_at(text, request.start()):
        return False
    before = text[:request.start()].rstrip()
    if not before:
        return True
    # A phrase such as "so that we can say make a list" reports a possible
    # command rather than issuing one. Keep the shorter, explicit "say make a
    # list" form available for dictated commands embedded in a take.
    if re.search(r"\b(?:so that\s+)?(?:we|you|i)\s+can\s+say\s*$", before,
                 flags=re.IGNORECASE):
        return False
    # Reported or hypothetical statements such as "I can make a list" and
    # "I said make a list" are prose, while an imperative embedded after
    # filler ("I'm gonna say make a list ...") remains available below.
    if re.search(r"\b(?:i|we|you|they)\s+(?:can|could|might|would|will|said)\s*$",
                 before, flags=re.IGNORECASE):
        return False
    # Imperative/quoted commands commonly follow other words. Planning and
    # reported intent commonly follow these phrases and should stay prose.
    return re.search(
        r"\b(?:don't|do not|didn't|did not|want to|need to|have to|should|could|"
        r"would|might|will)\s*$",
        before,
        flags=re.IGNORECASE,
    ) is None
_NUMBER_ITEM = r"(?:\d+|zero|one|two|three|four|five|six|seven|eight|nine|ten)\b"
_NUMBER_SEQUENCE = re.compile(
    rf"^{_NUMBER_ITEM}(?:(?:\s*,\s*(?:and\s+)?|\s+(?:and\s+)?){_NUMBER_ITEM})+",
    re.IGNORECASE,
)


def _list_payload(text: str) -> tuple[str, str]:
    """An explicit end marker supports prose after a list without guessing items."""
    parts = re.split(r"\bend (?:the )?list\b", text, maxsplit=1, flags=re.IGNORECASE)
    if len(parts) == 2:
        return parts[0].strip(" ,:;"), parts[1].lstrip(" ,.;:!?")
    # A short counting test has an unambiguous end even when the speaker keeps
    # talking: 'one two three just because ...' must not become one giant item.
    numbers = _NUMBER_SEQUENCE.match(text)
    if numbers:
        remainder = text[numbers.end():]
        if not remainder or remainder[0] in " ,.;:!?":
            return numbers.group(0), remainder.lstrip(" ,.;:!?")
    # A normal sentence boundary is also a safe list boundary when the speaker
    # continues talking after the requested items. Skip spoken layout markers;
    # those are consumed by _inline_breaks later in the normal pipeline.
    for sentence in re.finditer(r"(?<=[.!?])\s+(?=[A-ZÀ-ÖØ-Þ])", text):
        before = text[:sentence.start()]
        if re.search(r"\bnew\s+(?:line|paragraph)\.\s*$", before, re.IGNORECASE):
            continue
        # Without an explicit separator, sentence-per-item dictation should
        # stay a list (``cats. dogs.``). Commas or a spoken ``and`` provide
        # enough evidence that the speaker has finished the items and resumed
        # ordinary prose (``cats, dogs. Then buy them``).
        if "," not in before and not re.search(r"\band\b", before, re.IGNORECASE):
            continue
        following = text[sentence.end():].lstrip(" ,.;:!?")
        if re.match(r"(?:new\s+(?:line|paragraph)|next\s+bullet\s+point|end\s+(?:the\s+)?list)\b",
                    following, re.IGNORECASE):
            continue
        return text[:sentence.start() + 1].strip(" ,:;"), following
    return text, ""


LIST_LEAD = re.compile(
    r"^(?:please\s+)?(?:make|write|give me|create|get)\s+(?:me\s+)?(?:a\s+)?(?:list of|the following)\s+",
    re.IGNORECASE,
)
ITEM_SPLIT = re.compile(
    r"\s*\b(?:first|second|third|fourth|fifth|sixth|seventh|eighth|ninth|tenth|"
    r"next|then|also|and then)\b\s*",
    re.IGNORECASE,
)


_LIST_STOP = {"the", "a", "an", "to", "for", "of", "in", "on", "with"}


def _expand_bare_words(items: list[str]) -> list[str]:
    out: list[str] = []
    for item in items:
        words = item.split()
        if 2 <= len(words) <= 5 and all(
            word.isalpha() and word.lower() not in _LIST_STOP and len(word) < 16 for word in words
        ):
            out.extend(words)
        else:
            out.append(item)
    return out


def split_items(text: str) -> list[str]:
    text = LIST_LEAD.sub("", (text or "").strip()).strip(" .")
    if not text:
        return []
    # Explicit item boundaries take priority over words inside an item (for
    # example "research and development" or "first aid supplies").
    lines = [line.strip(" .,:;\t") for line in text.splitlines() if line.strip(" .,:;\t")]
    if len(lines) > 1:
        # A recognizer can combine physical lines with spoken bullet markers.
        # Strip only a leading marker; words within each item remain intact.
        lines = [re.sub(r"^(?:next[ \t]+)?bullet[ \t]+point\b[ \t]*[:,-]?[ \t]*", "", line,
                        flags=re.IGNORECASE) for line in lines]
        return [line for line in lines if line]
    marked = re.split(r"\b(?:next\s+)?bullet\s+point\b\s*[:,-]?\s*", text,
                      flags=re.IGNORECASE)
    if len(marked) > 1 and not marked[0].strip(" .,:;"):
        return [part.strip(" .,:;") for part in marked[1:] if part.strip(" .,:;")]
    if "," in text:
        bits = [re.sub(r"^and\s+", "", part.strip(" ."), flags=re.IGNORECASE)
                for part in text.split(",") if part.strip(" .")]
        if len(bits) >= 2:
            return [part for part in bits if part]
    # Recognizers may return '1 2 3' rather than 'one two three'.
    if re.fullmatch(r"\d+(?:\s+\d+)+", text):
        return text.split()
    numbered = re.split(r"\s*\b\d+[.)]\s*", text)
    numbered = [part.strip(" .") for part in numbered if part.strip()]
    if len(numbered) >= 2:
        return numbered
    stepped = [part.strip(" .") for part in ITEM_SPLIT.split(text) if part.strip()]
    if len(stepped) >= 2:
        return stepped
    anded = [part.strip(" .") for part in re.split(r"\band\b", text) if part.strip()]
    if len(anded) >= 2:
        return _expand_bare_words(anded)
    sentences = [part.strip(" .") for part in re.split(r"(?<=[.!?])\s+", text) if part.strip()]
    if len(sentences) >= 2:
        return sentences
    return _expand_bare_words([text])


def _to_list(text: str, *, numbered: bool) -> str:
    items = split_items(text)
    if not items:
        return text
    lines = []
    for index, item in enumerate(items, 1):
        item = item.strip(" .;:")
        if not item:
            continue
        item = item[:1].upper() + item[1:]
        lines.append(f"{index}. {item}" if numbered else f"- {item}")
    return "\n".join(lines)


def _sentence_case(text: str, code_mode: bool) -> str:
    if code_mode or not text:
        return text
    pieces = re.split(r"([.!?]\s+|\n+)", text)
    out: list[str] = []
    capitalize_next = True
    for idx, piece in enumerate(pieces):
        if not piece:
            continue
        if re.fullmatch(r"[.!?]\s+|\n+", piece):
            if piece.startswith(".") and out and looks_like_question(out[-1]):
                piece = "?" + piece[1:]
            out.append(piece)
            capitalize_next = True
            continue
        if capitalize_next:
            piece = piece[:1].upper() + piece[1:]
            capitalize_next = False
        # Final sentence piece: convert a model-emitted trailing '.' on a clear
        # spoken question into '?', or add terminal punctuation when missing.
        is_last = idx == len(pieces) - 1 or all(not p for p in pieces[idx + 1 :])
        if is_last:
            if piece.endswith(".") and not piece.endswith("...") and looks_like_question(piece):
                piece = piece[:-1] + "?"
            elif piece[-1] not in ".!?:\n":
                if looks_like_question(piece):
                    piece += "?"
                elif len(piece.split()) >= 2:
                    piece += "."
        out.append(piece)
    return "".join(out)


def _shorter(text: str) -> str:
    text = _remove_fillers(text)
    for pattern in HEDGES:
        text = re.sub(pattern, " ", text, flags=re.IGNORECASE)
    text = _collapse(text)
    sentences = re.split(r"(?<=[.!?])\s+", text)
    if len(sentences) > 2:
        text = " ".join(sentences[:2]).strip()
    return text


def _professional(text: str) -> str:
    for pattern, repl in CONTRACTIONS:
        text = re.sub(pattern, repl, text, flags=re.IGNORECASE)
    text = _shorter(text)
    return text


def _apply_command(text: str, command: str | None) -> str:
    if command == "discard":
        return ""
    if command == "paragraph":
        return (text + "\n\n") if text else "\n\n"
    if command == "newline":
        return (text + "\n") if text else "\n"
    if command == "shorter":
        return _shorter(text)
    if command == "professional":
        return _professional(text)
    if command == "bullets":
        return _to_list(text, numbered=False)
    if command == "numbered":
        return _to_list(text, numbered=True)
    return text


def infer_style(app_name: str) -> str:
    name = (app_name or "").lower()
    # Windows supplies "executable.exe window title"; title words must not
    # switch a browser or chat app into code mode. macOS supplies the process
    # name; X11 titles conventionally put the application after the last dash.
    # Keep arbitrary spaced titles on the X11 suffix path. Only the known
    # spaced T3 executable aliases need an exception to the existing parser.
    executable = re.match(r"^(t3 code(?: \(beta\))?|[^\s]+)\.exe(?:\s|$)", name)
    app_identity = executable.group(1) if executable else re.split(r"\s+[—–-]\s+", name)[-1]

    def has_hint(hints: tuple[str, ...], source: str = name) -> bool:
        return any(
            re.search(rf"(?<![a-z0-9]){re.escape(hint)}(?![a-z0-9])", source)
            for hint in hints
        )

    # T3 Code is an assistant composer. Its product name is not evidence
    # that dictation is being inserted into a source-code editor.
    if app_identity in {"t3 code", "t3 code (beta)", "t3-code", "t3code"}:
        return "default"
    if has_hint(CODE_HINTS, app_identity):
        return "code"
    if has_hint(EMAIL_HINTS):
        return "email"
    if has_hint(CHAT_HINTS):
        return "chat"
    return "default"


def polish_local(
    raw: str,
    *,
    app_name: str = "",
    vocab: list[tuple[str, str]] | None = None,
    remove_fillers: bool = True,
    fix_corrections: bool = True,
    text_cleanup: bool = True,
    output_format: str = "prose",
    snippets: dict[str, str] | None = None,
) -> PolishResult:
    if not text_cleanup:
        return PolishResult(raw or "")
    if output_format not in {"prose", "markdown"}:
        output_format = "prose"
    text = (raw or "").strip()
    if not text:
        return PolishResult("")

    expanded = match_snippet(text, snippets)
    if expanded is not None:
        return PolishResult(expanded, command="snippet")
    cased = _match_casing_command(text)
    if cased is not None:
        return PolishResult(cased, command="casing")

    style = infer_style(app_name)
    heading = HEADING_REQUEST.match(text) if output_format == "markdown" and style != "code" else None
    if heading:
        raw_level = heading.group("level").lower()
        level = int(raw_level) if raw_level.isdigit() else _HEADING_LEVELS[raw_level]
        original_title = heading.group("text").strip()
        title = _spoken_punct(original_title)
        title = _fix_pronouns(title)
        title = _light_grammar(title)
        title = _apply_vocabulary(title, vocab if vocab is not None else load_vocabulary())
        title = _tidy_spacing(title)
        title_before_case = title
        title = _sentence_case(title, code_mode=False)
        # A heading has no terminal full stop unless cleanup added one. Preserve
        # punctuation that the speaker/model supplied, especially ? and !.
        if title.endswith(".") and not title_before_case.endswith("."):
            title = title[:-1]
        return PolishResult("#" * level + " " + title, command="heading")
    request = LIST_REQUEST.search(text) if style != "code" else None
    if request is not None and _list_request_is_command(text, request):
        tail = text[request.end():].lstrip(" ,:;").rstrip(" .!?")
        if tail:
            items, following = _list_payload(tail)
            options = dict(app_name=app_name, vocab=vocab, remove_fillers=remove_fillers,
                           fix_corrections=fix_corrections, output_format=output_format)
            before = text[:request.start()].rstrip(" ,:;")
            # Each recursive call consumes the command, so the list can sit
            # inside a longer take without applying list formatting to its prose.
            cleaned = polish_local(items, **options)
            if cleaned.discarded:
                return cleaned
            numbered = (request.group("style") or "").lower() == "numbered"
            sections = []
            if before:
                sections.append(polish_local(before, **options).text)
            sections.append(_to_list(cleaned.text, numbered=numbered))
            if following:
                sections.append(polish_local(following, **options).text)
            return PolishResult("\n\n".join(part for part in sections if part),
                                command="numbered" if numbered else "bullets")

    body, command = _split_command(text) if style != "code" else (text, None)
    command_only = bool(command) and not body.strip()
    if command == "discard" and command_only:
        return PolishResult("", command=command, command_only=True, discarded=True)

    if style != "code":
        body = _inline_breaks(body)
    if remove_fillers:
        body = _remove_fillers(body)
    if fix_corrections and style != "code":
        body = _apply_corrections(body)
        body = _apply_inline_correct(body)
    body = _spoken_punct(body)
    # Pronouns before letter runs: "a p i" still merges (run is case-insensitive)
    # and this keeps a dictated "dash i" flag from being uppercased afterwards.
    body = _fix_pronouns(body)
    body = _merge_acronyms(body)
    body = _light_grammar(body)
    body = _apply_vocabulary(body, vocab if vocab is not None else load_vocabulary())
    if command in {"newline", "paragraph", "bullets", "numbered"}:
        body = _layout_sentence_spacing(body)
    body = _apply_command(body, command)
    if command == "discard":
        return PolishResult("", command=command, discarded=True)

    if style == "code":
        # A spoken single dash before a full word joins a compound name;
        # double dash starts a long option, and single-letter runs form flags.
        body = re.sub(r"\b(?:dash|minus)\s+(?:dash|minus)\b", "--", body, flags=re.IGNORECASE)
        body = re.sub(r"(?<=\w)\s+(?:dash|minus)\s+(?=\w{2})", "-", body, flags=re.IGNORECASE)
        # Bind spoken "dot" tightly (e.g. "foo dot py" -> "foo.py") without
        # gluing normal sentence-ending periods ("Done. Next" stays separated).
        body = re.sub(r"\s*\bdot\b\s*", ".", body, flags=re.IGNORECASE)
        for word, symbol in _SPOKEN_SYMBOLS.items():
            if word == "dot":
                continue
            body = re.sub(rf"\b{word}\b", symbol, body, flags=re.IGNORECASE)
        # Resolve double-dashes at the word level BEFORE any attach-right logic.
        body = re.sub(r"(-)\s+(-)", r"\1\2", body)
        for symbol in {"/", "_"}:
            pattern = re.escape(symbol)
            body = re.sub(rf"\s*{pattern}\s*", symbol, body)
        body = re.sub(r"(-+)\s+", r"\1", body)
        body = re.sub(r"\s*\|\s*", " | ", body)
        for symbol in {"=", "*", "~"}:
            pattern = re.escape(symbol)
            body = re.sub(rf"(?<!{pattern}){pattern}\s+", symbol, body)
        body = _collapse(body)
    if command not in {"newline", "paragraph", "bullets", "numbered"}:
        if command == "professional":
            body = _professional(body)
        if style != "code":
            # Normalize punctuation spacing before sentence casing so a fused
            # take such as ``sentence.the next`` gets a capital T.
            body = _tidy_spacing(body)
        body = _sentence_case(body, code_mode=(style == "code"))
    body = _strip_hallucinations(body)
    if command not in {"newline", "paragraph", "bullets", "numbered"}:
        if code := (style == "code"):
            # _tidy_spacing adds a space mid-word after '.', losing note.txt
            body = _collapse(body)
        else:
            body = _tidy_spacing(body)
    else:
        body = _collapse(body)
    return PolishResult(body, command=command, command_only=command_only)


def apply_edit(text: str, command: str | None) -> str:
    return _apply_command(text, command)


def polish(
    raw: str,
    *,
    app_name: str = "",
    vocab: list[tuple[str, str]] | None = None,
    remove_fillers: bool = True,
    fix_corrections: bool = True,
    text_cleanup: bool = True,
    output_format: str = "prose",
    snippets: dict[str, str] | None = None,
) -> PolishResult:
    return polish_local(
        raw,
        app_name=app_name,
        vocab=vocab,
        remove_fillers=remove_fillers,
        fix_corrections=fix_corrections,
        text_cleanup=text_cleanup,
        output_format=output_format,
        snippets=snippets,
    )
