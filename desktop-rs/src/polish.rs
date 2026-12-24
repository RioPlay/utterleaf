//! Zero-dependency local text polish, spoken punctuation, voice commands, snippets,
//! smart question detection, and dictation boundary spacing.

use std::collections::HashMap;

use crate::config::normalize_trigger;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandKind {
    None,
    Snippet,
    Casing,
    Heading,
    Discard,
    ReplaceLast,
    CorrectLast { target: String, replacement: String },
    Shorter,
    Professional,
    Bullets,
    Numbered,
    Paragraph,
    Newline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolishResult {
    pub text: String,
    pub command: CommandKind,
    pub discarded: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PolishOptions<'a> {
    pub app_name: &'a str,
    pub vocab: &'a [(String, String)],
    pub snippets: &'a HashMap<String, String>,
    pub text_cleanup: bool,
    pub remove_fillers: bool,
    pub fix_corrections: bool,
    pub output_format: &'a str, // "prose" | "markdown"
}

impl Default for PolishOptions<'_> {
    fn default() -> Self {
        static EMPTY_VOCAB: Vec<(String, String)> = Vec::new();
        static EMPTY_SNIPPETS: std::sync::OnceLock<HashMap<String, String>> = std::sync::OnceLock::new();
        Self {
            app_name: "",
            vocab: &EMPTY_VOCAB,
            snippets: EMPTY_SNIPPETS.get_or_init(HashMap::new),
            text_cleanup: true,
            remove_fillers: true,
            fix_corrections: true,
            output_format: "prose",
        }
    }
}

/// Infer formatting style from `"executable.exe Window Title"`.
/// Keeps assistant composers (T3 Code, Codex) in prose mode while real IDEs/terminals stay in code mode.
pub fn infer_style(app_name: &str) -> &'static str {
    let lower = app_name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return "default";
    }
    fn split_dash_tail(s: &str) -> &str {
        [" — ", " – ", " - "]
            .iter()
            .filter_map(|sep| s.rsplit_once(sep).map(|(_, tail)| tail))
            .min_by_key(|tail| tail.len())
            .unwrap_or(s)
            .trim()
    }
    let identity = if let Some(exe_end) = lower.find(".exe") {
        let before = &lower[..exe_end];
        if before == "t3 code" || before == "t3 code (beta)" || !before.contains(' ') {
            before
        } else {
            split_dash_tail(&lower)
        }
    } else {
        split_dash_tail(&lower)
    };
    if matches!(identity, "t3 code" | "t3 code (beta)" | "t3-code" | "t3code") {
        return "default";
    }
    const CODE_HINTS: &[&str] = &[
        "code", "cursor", "windsurf", "zed", "nvim", "vim", "pycharm", "idea", "clion",
        "rustrover", "webstorm", "goland", "sublime", "notepad++", "terminal", "powershell",
        "pwsh", "cmd", "wt", "alacritty", "wezterm", "kitty", "iterm", "warp", "xcode",
    ];
    for &hint in CODE_HINTS {
        if has_word_token(identity, hint) {
            return "code";
        }
    }
    "default"
}

fn has_word_token(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let left_ok = abs == 0
            || !haystack[..abs].chars().next_back().unwrap().is_alphanumeric();
        let end = abs + needle.len();
        let right_ok = end == haystack.len()
            || !haystack[end..].chars().next().unwrap().is_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        let step = haystack[abs..].chars().next().map_or(1, char::len_utf8);
        start = abs + step;
    }
    false
}

/// Main local deterministic polish pipeline.
pub fn polish_local(raw: &str, opts: &PolishOptions<'_>) -> PolishResult {
    if !opts.text_cleanup {
        return PolishResult {
            text: raw.to_string(),
            command: CommandKind::None,
            discarded: false,
        };
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return PolishResult {
            text: String::new(),
            command: CommandKind::None,
            discarded: false,
        };
    }

    // 1. Whole-take voice snippets ("snippet <trigger>" or exact "<trigger>")
    if let Some(expanded) = match_snippet(trimmed, opts.snippets) {
        return PolishResult {
            text: expanded,
            command: CommandKind::Snippet,
            discarded: false,
        };
    }

    let style = infer_style(opts.app_name);
    let code_mode = style == "code";

    // 2. Whole-take casing commands ("camel case user id", "snake case ...", "kebab case ...")
    if let Some(cased) = match_casing_command(trimmed) {
        return PolishResult {
            text: cased,
            command: CommandKind::Casing,
            discarded: false,
        };
    }

    // 3. Whole-take "scratch that" / "scratch that, <replacement>" / "correct <old> to <new>"
    if !code_mode {
        if let Some(res) = match_edit_command(trimmed, opts) {
            return res;
        }
    }

    // 4. Markdown heading command ("heading 2 architecture notes")
    if !code_mode && opts.output_format == "markdown" {
        if let Some(heading) = match_heading(trimmed, opts) {
            return PolishResult {
                text: heading,
                command: CommandKind::Heading,
                discarded: false,
            };
        }
    }

    // 5. List commands ("make a bulleted/numbered list ...")
    if !code_mode {
        if let Some(list_res) = match_list_command(trimmed, opts) {
            return list_res;
        }
    }

    // 6. Trailing/whole take commands ("make this shorter", "make it more professional", "new paragraph", "new line")
    let (mut body, mut cmd) = if code_mode {
        (trimmed.to_string(), CommandKind::None)
    } else {
        split_trailing_command(trimmed)
    };

    if cmd == CommandKind::Discard && body.trim().is_empty() {
        return PolishResult {
            text: String::new(),
            command: CommandKind::Discard,
            discarded: true,
        };
    }

    // 7. Inline cleanup chain
    if opts.remove_fillers {
        body = remove_fillers(&body);
    }
    if opts.fix_corrections && !code_mode {
        body = apply_corrections(&body);
    }
    if !code_mode {
        body = apply_spoken_punctuation(&body);
    }
    body = fix_contractions_and_pronouns(&body, code_mode);
    body = apply_vocabulary(&body, opts.vocab);
    body = tidy_spacing(&body);
    body = sentence_case(&body, code_mode);

    match cmd {
        CommandKind::Shorter => body = make_shorter(&body),
        CommandKind::Professional => body = make_professional(&body),
        CommandKind::Paragraph => {
            if body.is_empty() {
                body = "\n\n".to_string();
            } else {
                body.push_str("\n\n");
            }
        }
        CommandKind::Newline => {
            if body.is_empty() {
                body = "\n".to_string();
            } else {
                body.push('\n');
            }
        }
        CommandKind::Discard => {
            body.clear();
            return PolishResult {
                text: body,
                command: CommandKind::Discard,
                discarded: true,
            };
        }
        _ => {}
    }
    if body.is_empty() && cmd == CommandKind::None {
        cmd = CommandKind::None;
    }

    PolishResult {
        text: body,
        command: cmd,
        discarded: false,
    }
}

pub fn match_snippet(raw: &str, snippets: &HashMap<String, String>) -> Option<String> {
    if snippets.is_empty() {
        return None;
    }
    let norm = normalize_trigger(raw);
    if norm.is_empty() {
        return None;
    }
    if let Some(rest) = norm.strip_prefix("snippet ") {
        if let Some(exp) = snippets.get(rest.trim()) {
            return Some(exp.clone());
        }
    }
    snippets.get(&norm).cloned()
}

/// Whole-take casing commands only (so ordinary prose like "I prefer snake case for Python" is untouched).
fn match_casing_command(raw: &str) -> Option<String> {
    let cleaned = raw.trim().trim_end_matches(['.', '!', '?', ',', ';', ':']).trim();
    let lower = cleaned.to_ascii_lowercase();
    let (kind, rest) = if let Some(r) = lower.strip_prefix("camel case ") {
        ("camel", r)
    } else if let Some(r) = lower.strip_prefix("snake case ") {
        ("snake", r)
    } else if let Some(r) = lower.strip_prefix("kebab case ") {
        ("kebab", r)
    } else if let Some(r) = lower.strip_prefix("pascal case ") {
        ("pascal", r)
    } else if let Some(r) = lower.strip_prefix("screaming snake case ") {
        ("screaming", r)
    } else {
        return None;
    };
    let words: Vec<String> = rest
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_string())
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() || words.len() > 8 {
        return None;
    }
    // Reject obvious prose prepositions right after the command ("snake case for python variables")
    if matches!(words[0].as_str(), "for" | "in" | "is" | "are" | "was" | "with" | "instead" | "or") {
        return None;
    }
    let out = match kind {
        "snake" => words.join("_"),
        "kebab" => words.join("-"),
        "screaming" => words.join("_").to_ascii_uppercase(),
        "pascal" => words.iter().map(|w| cap_first(w)).collect::<String>(),
        "camel" => {
            let mut s = words[0].clone();
            for w in &words[1..] {
                s.push_str(&cap_first(w));
            }
            s
        }
        _ => return None,
    };
    Some(out)
}

fn match_edit_command(raw: &str, opts: &PolishOptions<'_>) -> Option<PolishResult> {
    let stripped = raw.trim().trim_end_matches(['.', '!', '?']).trim();
    let lower = stripped.to_ascii_lowercase();

    // Exact "scratch that" / "scratch, that" / "never mind" / "delete that"
    let norm_scratch = lower.replace(',', " ");
    let collapsed = collapse_spaces(&norm_scratch);
    if matches!(collapsed.as_str(), "scratch that" | "delete that" | "undo that") {
        return Some(PolishResult {
            text: String::new(),
            command: CommandKind::Discard,
            discarded: true,
        });
    }

    // "scratch that, <replacement>"
    for prefix in ["scratch that,", "scratch that ", "scratch, that,", "scratch, that "] {
        if lower.starts_with(prefix) {
            let replacement_raw = stripped[prefix.len()..].trim_start_matches([',', ' ', ':', '-']).trim();
            if !replacement_raw.is_empty() {
                let inner = polish_local(replacement_raw, opts);
                return Some(PolishResult {
                    text: inner.text,
                    command: CommandKind::ReplaceLast,
                    discarded: false,
                });
            }
        }
    }

    // "correct <old> to <new>" / "replace <old> with <new>"
    for (prefix, sep) in [("correct ", " to "), ("replace ", " with "), ("change ", " to ")] {
        if lower.starts_with(prefix) {
            let tail = &stripped[prefix.len()..];
            let tail_lower = &lower[prefix.len()..];
            if let Some(sep_idx) = tail_lower.rfind(sep) {
                let target = tail[..sep_idx].trim().trim_matches('"').trim();
                let repl = tail[sep_idx + sep.len()..].trim().trim_matches('"').trim();
                if !target.is_empty() && !repl.is_empty() && target.split_whitespace().count() <= 6 {
                    return Some(PolishResult {
                        text: repl.to_string(),
                        command: CommandKind::CorrectLast {
                            target: target.to_string(),
                            replacement: repl.to_string(),
                        },
                        discarded: false,
                    });
                }
            }
        }
    }

    None
}

fn match_heading(raw: &str, opts: &PolishOptions<'_>) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let rest = lower.strip_prefix("heading ")?;
    let mut parts = rest.splitn(2, ' ');
    let lvl_tok = parts.next()?.trim_end_matches([':', ',', '.']);
    let level: usize = match lvl_tok {
        "1" | "one" => 1,
        "2" | "two" => 2,
        "3" | "three" => 3,
        "4" | "four" => 4,
        _ => return None,
    };
    let offset = "heading ".len() + lvl_tok.len();
    let title_raw = raw[offset..].trim_start_matches([' ', ':', ',', '-', '.']).trim();
    if title_raw.is_empty() {
        return None;
    }
    let mut title = apply_spoken_punctuation(title_raw);
    title = fix_contractions_and_pronouns(&title, false);
    title = apply_vocabulary(&title, opts.vocab);
    title = tidy_spacing(&title);
    let had_dot = title.ends_with('.');
    title = sentence_case(&title, false);
    if title.ends_with('.') && !had_dot {
        title.pop();
    }
    Some(format!("{} {}", "#".repeat(level), title))
}

fn match_list_command(raw: &str, opts: &PolishOptions<'_>) -> Option<PolishResult> {
    let lower = raw.to_ascii_lowercase();
    let (numbered, prefix_len) = if let Some((pos, len)) = find_any(&lower, &[
        "make a numbered list",
        "start a numbered list",
        "numbered list",
    ]) {
        if pos > 0 { return None; }
        (true, len)
    } else if let Some((pos, len)) = find_any(&lower, &[
        "make a bulleted list",
        "make a bullet list",
        "make a bolded list",
        "start a bulleted list",
        "bulleted list",
    ]) {
        if pos > 0 { return None; }
        (false, len)
    } else {
        return None;
    };

    let tail = raw[prefix_len..].trim_start_matches([' ', ',', ':', ';', '-']).trim();
    if tail.is_empty() {
        return None;
    }
    let items = split_list_items(tail);
    if items.is_empty() {
        return None;
    }
    let mut lines = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let mut clean = if opts.remove_fillers {
            remove_fillers(item)
        } else {
            item.clone()
        };
        clean = apply_spoken_punctuation(&clean);
        clean = fix_contractions_and_pronouns(&clean, false);
        clean = apply_vocabulary(&clean, opts.vocab);
        clean = tidy_spacing(&clean);
        clean = clean.trim_matches([' ', '.', ';', ':']).to_string();
        if clean.is_empty() {
            continue;
        }
        clean = cap_first(&clean);
        if numbered {
            lines.push(format!("{}. {}", idx + 1, clean));
        } else {
            lines.push(format!("- {}", clean));
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(PolishResult {
        text: lines.join("\n"),
        command: if numbered { CommandKind::Numbered } else { CommandKind::Bullets },
        discarded: false,
    })
}

fn find_any(haystack: &str, needles: &[&str]) -> Option<(usize, usize)> {
    for &n in needles {
        if let Some(pos) = haystack.find(n) {
            return Some((pos, n.len()));
        }
    }
    None
}

fn split_list_items(raw: &str) -> Vec<String> {
    let mut text = raw.trim().trim_end_matches(['.', '!', '?']).to_string();
    // Normalize explicit spoken item separators to a sentinel
    for sep in [
        "next bullet point",
        "bullet point",
        "next item",
        "next point",
        "next number",
    ] {
        text = replace_ci_phrase(&text, sep, "\x1F");
    }
    if text.contains('\x1F') {
        return text
            .split('\x1F')
            .map(|s| s.trim().trim_matches([',', ';', '.']).trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    // Check ordinal markers: "first ... second ... third ..."
    let lower = text.to_ascii_lowercase();
    if lower.contains("first") && lower.contains("second") {
        let mut t = text.clone();
        for ord in ["first", "second", "third", "fourth", "fifth", "sixth"] {
            t = replace_ci_phrase(&t, ord, "\x1F");
        }
        let items: Vec<String> = t
            .split('\x1F')
            .map(|s| s.trim().trim_matches([',', ';', '.', ':']).trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if items.len() >= 2 {
            return items;
        }
    }
    // Fall back to comma / "and" / space-separated short tokens ("1 2 3")
    if text.contains(',') {
        return text
            .split(',')
            .map(|s| s.trim().trim_start_matches("and ").trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() >= 2 && words.len() <= 6 && words.iter().all(|w| w.len() <= 12) {
        return words.into_iter().map(|w| w.to_string()).collect();
    }
    vec![text]
}

fn split_trailing_command(raw: &str) -> (String, CommandKind) {
    let trimmed = raw.trim();
    let no_punct = trimmed.trim_end_matches(['.', '!', '?']).trim();
    let lower = no_punct.to_ascii_lowercase();

    let suffixes: &[(&str, CommandKind)] = &[
        ("make this shorter", CommandKind::Shorter),
        ("make it shorter", CommandKind::Shorter),
        ("make it more professional", CommandKind::Professional),
        ("make this more professional", CommandKind::Professional),
        ("new paragraph", CommandKind::Paragraph),
        ("new line", CommandKind::Newline),
        ("scratch that", CommandKind::Discard),
    ];

    for (phrase, kind) in suffixes {
        if lower == *phrase {
            return (String::new(), kind.clone());
        }
        if lower.ends_with(phrase) {
            let cut = no_punct.len() - phrase.len();
            let before = no_punct[..cut].trim_end_matches([' ', ',', ';', ':', '-', '.']).trim();
            // Ensure word boundary before suffix
            if cut == 0 || !no_punct[..cut].chars().next_back().unwrap().is_alphanumeric() {
                return (before.to_string(), kind.clone());
            }
        }
    }
    (trimmed.to_string(), CommandKind::None)
}

pub fn remove_fillers(text: &str) -> String {
    let mut out = Vec::new();
    for tok in text.split_whitespace() {
        let bare = tok
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_ascii_lowercase();
        if matches!(bare.as_str(), "um" | "uh" | "umm" | "uhh" | "erm" | "hmm" | "hm") {
            continue;
        }
        out.push(tok);
    }
    out.join(" ")
}

/// Handle spoken self-corrections like "meet at 2 no wait 3" -> "meet at 3" or "let's go Tuesday, I mean Wednesday".
fn apply_corrections(text: &str) -> String {
    let mut cur = text.to_string();
    for marker in ["no wait", "actually no", "i mean", "or rather"] {
        loop {
            let lower = cur.to_ascii_lowercase();
            let Some(pos) = find_phrase_boundary(&lower, marker) else {
                break;
            };
            let before = cur[..pos].trim_end_matches([' ', ',', ';', '-', '.']);
            let after = cur[pos + marker.len()..].trim_start_matches([' ', ',', ';', '-', '.']);
            if after.is_empty() {
                cur = before.to_string();
                break;
            }
            // Drop up to 2 words immediately preceding the correction marker (or entire short clause if <= 3 words)
            let before_words: Vec<&str> = before.split_whitespace().collect();
            let after_words: Vec<&str> = after.split_whitespace().collect();
            let drop_n = after_words.len().min(3).min(before_words.len());
            let keep = &before_words[..before_words.len().saturating_sub(drop_n)];
            if keep.is_empty() {
                cur = after.to_string();
            } else {
                cur = format!("{} {}", keep.join(" "), after);
            }
        }
    }
    cur
}

pub fn apply_spoken_punctuation(text: &str) -> String {
    let mut out = text.to_string();
    let table: &[(&str, &str)] = &[
        ("new paragraph", "\n\n"),
        ("new line", "\n"),
        ("question mark", "?"),
        ("exclamation mark", "!"),
        ("exclamation point", "!"),
        ("full stop", "."),
        ("semicolon", ";"),
        ("semi colon", ";"),
        ("colon", ":"),
        ("comma", ","),
        ("period", "."),
        ("ellipsis", "..."),
        ("open parenthesis", "("),
        ("close parenthesis", ")"),
        ("open quote", "\""),
        ("close quote", "\""),
    ];
    for &(phrase, sym) in table {
        out = replace_ci_phrase(&out, phrase, sym);
    }
    out
}

fn fix_contractions_and_pronouns(text: &str, code_mode: bool) -> String {
    if code_mode {
        return text.to_string();
    }
    let mut out = Vec::new();
    for tok in text.split_whitespace() {
        let fixed = match tok {
            "i" => "I",
            "i'm" | "im" => "I'm",
            "i've" => "I've",
            "i'll" => "I'll",
            "i'd" => "I'd",
            "i," => "I,",
            "i." => "I.",
            "i?" => "I?",
            "i!" => "I!",
            "dont" => "don't",
            "cant" => "can't",
            "wont" => "won't",
            "didnt" => "didn't",
            "doesnt" => "doesn't",
            "isnt" => "isn't",
            "arent" => "aren't",
            "wasnt" => "wasn't",
            "werent" => "weren't",
            "couldnt" => "couldn't",
            "wouldnt" => "wouldn't",
            "shouldnt" => "shouldn't",
            "thats" => "that's",
            "whats" => "what's",
            "heres" => "here's",
            "theres" => "there's",
            "youre" => "you're",
            "theyre" => "they're",
            "weve" => "we've",
            "youve" => "you've",
            "theyve" => "they've",
            other => other,
        };
        out.push(fixed);
    }
    out.join(" ")
}

/// Single-pass longest-match case-insensitive vocabulary replacement (backslash-safe).
pub fn apply_vocabulary(text: &str, vocab: &[(String, String)]) -> String {
    if vocab.is_empty() || text.is_empty() {
        return text.to_string();
    }
    let lower = text.to_ascii_lowercase();
    let lower_pairs: Vec<(String, &str)> = vocab
        .iter()
        .filter(|(s, _)| !s.is_empty())
        .map(|(s, w)| (s.to_ascii_lowercase(), w.as_str()))
        .collect();
    if lower_pairs.is_empty() {
        return text.to_string();
    }

    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let bytes = lower.as_bytes();
    while i < text.len() {
        let mut matched = None;
        let left_boundary = i == 0 || !text[..i].chars().next_back().unwrap().is_alphanumeric();
        if left_boundary {
            for (needle, repl) in &lower_pairs {
                if lower[i..].starts_with(needle.as_str()) {
                    let end = i + needle.len();
                    let right_boundary = end == text.len()
                        || !text[end..].chars().next().unwrap().is_alphanumeric();
                    if right_boundary {
                        matched = Some((end, *repl));
                        break;
                    }
                }
            }
        }
        if let Some((end, repl)) = matched {
            out.push_str(repl);
            i = end;
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        let _ = bytes;
    }
    out
}

pub fn tidy_spacing(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\n' {
            while out.ends_with(' ') {
                out.pop();
            }
            out.push('\n');
            prev_space = false;
            continue;
        }
        if c.is_whitespace() {
            if !prev_space && !out.is_empty() && !out.ends_with('\n') && !out.ends_with('(') {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        if matches!(c, '.' | ',' | '?' | '!' | ';' | ':' | ')') {
            while out.ends_with(' ') {
                out.pop();
            }
            // Collapse accidental duplicate terminal punctuation (e.g. ".." -> "." except "...")
            if matches!(c, '.' | '?' | '!' | ',') && out.ends_with(c) && c != '.' {
                continue;
            }
            out.push(c);
            prev_space = false;
            // Ensure space after punctuation when immediately followed by a letter (fixes run-on sentences!)
            if let Some(&next) = chars.peek() {
                if next.is_alphabetic() && matches!(c, '.' | '?' | '!' | ',' | ';' | ':') {
                    // Don't split decimals or abbreviations like "v2.0" or "e.g."
                    let prev_digit = out.chars().rev().nth(1).is_some_and(|p| p.is_ascii_digit());
                    if !(c == '.' && prev_digit) {
                        out.push(' ');
                        prev_space = true;
                    }
                }
            }
            continue;
        }
        out.push(c);
        prev_space = false;
    }
    out.trim_matches(' ').to_string()
}

/// Detect clear spoken English questions that ASR ended with `.` or no punctuation.
pub fn looks_like_question(sentence: &str) -> bool {
    let cleaned = sentence.trim().trim_end_matches(['.', '!', '?', ' ']).trim();
    if cleaned.is_empty() {
        return false;
    }
    let words: Vec<String> = cleaned
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'').to_ascii_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() < 2 {
        return false;
    }
    // Strip leading conversational interjections ("hey", "so", "wait", "actually", "um")
    let mut start = 0usize;
    while start + 2 <= words.len()
        && matches!(
            words[start].as_str(),
            "hey" | "so" | "well" | "wait" | "actually" | "okay" | "ok" | "and" | "but" | "also" | "alright"
        )
    {
        start += 1;
    }
    let w = &words[start..];
    if w.len() < 2 {
        return false;
    }
    let first = w[0].as_str();
    let second = w[1].as_str();

    // Direct Wh-questions (skip declarative clauses like "what a great day", "how to fix ...")
    if matches!(first, "who" | "what" | "where" | "when" | "why" | "how" | "which" | "whose") {
        if first == "how" && matches!(second, "to" | "about") {
            return second == "about";
        }
        if first == "what" && second == "a" {
            return false;
        }
        if matches!(
            second,
            "is" | "are" | "was" | "were" | "do" | "does" | "did" | "can" | "could" | "would"
                | "will" | "should" | "has" | "have" | "had" | "am" | "about" | "time" | "kind"
                | "sort" | "many" | "much" | "long" | "far" | "often" | "old" | "else" | "happened"
                | "goes" | "went" | "makes" | "made" | "needs" | "needed" | "do's" | "you" | "we"
                | "they" | "he" | "she" | "it" | "this" | "that" | "the" | "one"
        ) || first.ends_with("'s")
        {
            return true;
        }
    }
    // Contracted Wh-questions ("what's", "where's", "who's", "how's", "when's", "why's")
    if matches!(first, "what's" | "where's" | "who's" | "how's" | "when's" | "why's") {
        return true;
    }
    // Auxiliary-subject inversion ("can you", "is this", "do we", "are we", "did it", "have you")
    if matches!(
        first,
        "is" | "are" | "was" | "were" | "am" | "do" | "does" | "did" | "can" | "could"
            | "will" | "would" | "should" | "shall" | "may" | "might" | "have" | "has" | "had"
            | "isn't" | "aren't" | "wasn't" | "weren't" | "don't" | "doesn't" | "didn't"
            | "can't" | "couldn't" | "won't" | "wouldn't" | "shouldn't" | "haven't" | "hasn't"
    ) && matches!(
        second,
        "i" | "you" | "we" | "they" | "he" | "she" | "it" | "this" | "that" | "these" | "those"
            | "there" | "anyone" | "anybody" | "everyone" | "something" | "anything" | "the" | "a" | "my" | "your" | "our"
    ) {
        return true;
    }
    // Trailing tag questions ("..., right", "..., isn't it", "..., don't you")
    let last = w[w.len() - 1].as_str();
    if matches!(last, "right") && w.len() >= 3 {
        return true;
    }
    false
}

fn sentence_case(text: &str, code_mode: bool) -> String {
    if code_mode || text.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 2);
    let mut sentence_start = 0usize;
    let mut cap_next = true;
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            out.push('\n');
            cap_next = true;
            sentence_start = out.len();
            i += 1;
            continue;
        }
        // A leading quantity starts the sentence. Preserve the case of its unit.
        if c.is_ascii_digit() {
            cap_next = false;
        }
        if cap_next && c.is_alphabetic() {
            for uc in c.to_uppercase() {
                out.push(uc);
            }
            cap_next = false;
            i += 1;
            continue;
        }
        if matches!(c, '.' | '!' | '?') {
            let is_ellipsis = c == '.' && i + 2 < chars.len() && chars[i + 1] == '.' && chars[i + 2] == '.';
            if is_ellipsis {
                out.push_str("...");
                i += 3;
                cap_next = true;
                sentence_start = out.len();
                continue;
            }
            let at_end = i + 1 == chars.len() || chars[i + 1].is_whitespace();
            if c == '.' && at_end && looks_like_question(&out[sentence_start..]) {
                out.push('?');
            } else {
                out.push(c);
            }
            if at_end {
                cap_next = true;
                sentence_start = out.len();
            }
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }

    // Add terminal punctuation on the final sentence if missing
    let final_seg = out[sentence_start..].trim();
    if !final_seg.is_empty() {
        let last = out.chars().next_back().unwrap_or(' ');
        if !matches!(last, '.' | '!' | '?' | ':' | '\n') {
            if looks_like_question(final_seg) {
                out.push('?');
            } else if final_seg.split_whitespace().count() >= 2 {
                out.push('.');
            }
        }
    }
    out
}

fn make_shorter(text: &str) -> String {
    let mut cur = remove_fillers(text);
    for hedge in [
        "i think that", "i think", "kind of", "sort of", "basically", "literally",
        "actually", "honestly", "just wanted to say", "to be honest", "in my opinion",
    ] {
        cur = replace_ci_phrase(&cur, hedge, "");
    }
    cur = tidy_spacing(&cur);
    sentence_case(&cur, false)
}

fn make_professional(text: &str) -> String {
    let mut cur = make_shorter(text);
    for &(slang, formal) in &[
        ("gonna", "going to"),
        ("wanna", "want to"),
        ("gotta", "have to"),
        ("kinda", "somewhat"),
        ("sorta", "somewhat"),
        ("don't", "do not"),
        ("can't", "cannot"),
        ("won't", "will not"),
        ("isn't", "is not"),
        ("aren't", "are not"),
        ("didn't", "did not"),
        ("doesn't", "does not"),
        ("it's", "it is"),
        ("that's", "that is"),
        ("i'm", "I am"),
        ("we're", "we are"),
        ("they're", "they are"),
    ] {
        cur = replace_ci_phrase(&cur, slang, formal);
    }
    tidy_spacing(&cur)
}

/// Apply boundary spacing when inserting consecutive dictations into the same target window.
pub fn prepare_delivery(text: &str, command: &CommandKind, needs_leading_space: bool) -> String {
    if text.is_empty() || matches!(command, CommandKind::Snippet | CommandKind::Paragraph | CommandKind::Newline) {
        return text.to_string();
    }
    if needs_leading_space
        && !text.starts_with([' ', '\n', '\t', '.', ',', '?', '!', ';', ':', ')'])
    {
        format!(" {text}")
    } else {
        text.to_string()
    }
}

/// Replace the last case-insensitive occurrence of `target` in `previous` with `replacement`.
pub fn replace_last_occurrence(previous: &str, target: &str, replacement: &str) -> Option<String> {
    let prev_lower = previous.to_ascii_lowercase();
    let tgt_lower = target.trim().to_ascii_lowercase();
    if tgt_lower.is_empty() {
        return None;
    }
    let mut search_end = prev_lower.len();
    while let Some(pos) = prev_lower[..search_end].rfind(&tgt_lower) {
        let end = pos + tgt_lower.len();
        let left_ok = pos == 0 || !prev_lower[..pos].chars().next_back().unwrap().is_alphanumeric();
        let right_ok = end == prev_lower.len() || !prev_lower[end..].chars().next().unwrap().is_alphanumeric();
        if left_ok && right_ok {
            // Match capitalization of the replaced word if it started with an uppercase letter
            let first_upper = previous[pos..].chars().next().is_some_and(|c| c.is_uppercase());
            let repl = if first_upper && replacement.chars().next().is_some_and(|c| c.is_lowercase()) {
                cap_first(replacement)
            } else {
                replacement.to_string()
            };
            let mut updated = String::with_capacity(previous.len() + repl.len());
            updated.push_str(&previous[..pos]);
            updated.push_str(&repl);
            updated.push_str(&previous[end..]);
            return Some(updated);
        }
        if pos == 0 {
            break;
        }
        search_end = pos;
    }
    None
}

fn find_phrase_boundary(lower: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    let mut start = 0;
    while let Some(rel) = lower[start..].find(needle) {
        let abs = start + rel;
        let end = abs + needle.len();
        let left_ok = abs == 0 || !lower[..abs].chars().next_back().unwrap().is_alphanumeric();
        let right_ok = end == lower.len() || !lower[end..].chars().next().unwrap().is_alphanumeric();
        if left_ok && right_ok {
            return Some(abs);
        }
        let step = lower[abs..].chars().next().map_or(1, char::len_utf8);
        start = abs + step;
    }
    None
}

fn replace_ci_phrase(text: &str, phrase: &str, repl: &str) -> String {
    let needle = phrase.to_ascii_lowercase();
    let mut cur = text.to_string();
    let mut search_from = 0usize;
    loop {
        let lower = cur.to_ascii_lowercase();
        let Some(rel) = find_phrase_boundary(&lower[search_from..], &needle) else {
            break;
        };
        let abs = search_from + rel;
        let end = abs + needle.len();
        cur.replace_range(abs..end, repl);
        search_from = abs + repl.len();
    }
    cur
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cap_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leading_numbers_preserve_units_and_sentence_boundaries() {
        assert_eq!(sentence_case("1.23 kg", false), "1.23 kg.");
        assert_eq!(sentence_case("3.14 is pi. next up", false), "3.14 is pi. Next up.");
        assert_eq!(sentence_case("10 mL. 5 mg", false), "10 mL. 5 mg.");
        assert_eq!(sentence_case("1. first item", false), "1. First item.");
        assert_eq!(sentence_case("3.14 is pi", true), "3.14 is pi");
    }

    #[test]
    fn polish_handles_fillers_questions_punctuation_and_vocab() {
        let vocab = vec![("utter leaf".into(), "Utterleaf".into())];
        let opts = PolishOptions {
            vocab: &vocab,
            ..Default::default()
        };
        assert_eq!(
            polish_local("um how does utter leaf work", &opts).text,
            "How does Utterleaf work?"
        );
        assert_eq!(
            polish_local("we can see period", &opts).text,
            "We can see."
        );
        assert_eq!(
            polish_local("The first sentence.The second sentence", &opts).text,
            "The first sentence. The second sentence."
        );
    }

    #[test]
    fn style_keeps_t3_code_prose_and_editors_code() {
        assert_eq!(infer_style("T3 Code (Beta).exe T3 Code (Beta)"), "default");
        assert_eq!(infer_style("Code.exe T3 Code (Beta)"), "code");
        assert_eq!(infer_style("Windows Terminal.exe T3 Code"), "code");
    }

    #[test]
    fn snippets_and_casing_and_lists_work_without_mangling_prose() {
        let mut snippets = HashMap::new();
        snippets.insert("work email".into(), "alex@example.com".into());
        let opts = PolishOptions {
            snippets: &snippets,
            output_format: "markdown",
            ..Default::default()
        };
        let r = polish_local("snippet work email.", &opts);
        assert_eq!(r.command, CommandKind::Snippet);
        assert_eq!(r.text, "alex@example.com");

        assert_eq!(polish_local("snake case user profile", &opts).text, "user_profile");
        assert_eq!(polish_local("camel case user profile", &opts).text, "userProfile");
        // Prose mentioning snake case is NOT mangled
        assert_eq!(
            polish_local("I prefer snake case for Python variables.", &opts).text,
            "I prefer snake case for Python variables."
        );

        let list = polish_local("Make a bulleted list first apples second bananas third pears", &opts);
        assert_eq!(list.command, CommandKind::Bullets);
        assert_eq!(list.text, "- Apples\n- Bananas\n- Pears");

        let corr = polish_local("correct Tuesday to Wednesday", &opts);
        assert_eq!(
            corr.command,
            CommandKind::CorrectLast {
                target: "Tuesday".into(),
                replacement: "Wednesday".into()
            }
        );
        assert_eq!(
            replace_last_occurrence("Let's meet on Tuesday.", "Tuesday", "Wednesday").as_deref(),
            Some("Let's meet on Wednesday.")
        );
    }

    #[test]
    fn unicode_multibyte_and_supplementary_scalars_never_panic_on_byte_boundaries() {
        let vocab = vec![("café".into(), "Café".into()), ("rocket".into(), "🚀".into())];
        let opts = PolishOptions {
            vocab: &vocab,
            ..Default::default()
        };
        // Multi-byte UTF-8 (café, em-dash —, 4-byte rocket 🚀) + spoken punctuation + replacement
        let res = polish_local("let's meet at the café — launch the rocket period", &opts);
        assert_eq!(res.text, "Let's meet at the Café — launch the 🚀.");
        // Confirm scalar count vs UTF-8 byte length (review-text-units: Backspace deletes 1 scalar for 🚀)
        assert_eq!("Hi 🚀".chars().count(), 4);
        assert_eq!("Hi 🚀".len(), 7);
        assert_eq!(
            replace_last_occurrence("Launch 🚀 at café today.", "today", "tomorrow").as_deref(),
            Some("Launch 🚀 at café tomorrow.")
        );
        // Non-ASCII app titles in infer_style must never panic on byte boundary advance
        assert_eq!(infer_style("Notes — café 🚀 — Visual Studio Code"), "code");
        assert_eq!(infer_style("Notes — café 🚀 — T3 Code"), "default");
    }
}
