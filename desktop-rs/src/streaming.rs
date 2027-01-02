//! Confirm overlapping decodes twice, sliding at sentence or confirmed word boundaries.

use std::collections::HashMap;

use crate::wav::SAMPLE_RATE;
use crate::config::normalize_trigger;
use crate::ort::TimedWord;
use crate::polish::{apply_spoken_punctuation, tidy_spacing};

pub struct StreamCommitter {
    prev_words: Vec<TimedWord>,
    /// Confirmed words overlapping the current audio window.
    context: Vec<TimedWord>,
    /// Full committed text across all completed + active sentences
    committed_all: Vec<String>,
    /// Start of retained audio for the next preview and final decode
    pub decode_start_sample: usize,
    pub last_committed_end_sec: f32,
    pub committed_count: usize,
    pub sentence_start_next: bool,
}

impl StreamCommitter {
    pub fn new() -> Self {
        Self {
            prev_words: Vec::new(),
            context: Vec::new(),
            committed_all: Vec::new(),
            decode_start_sample: 0,
            last_committed_end_sec: 0.0,
            committed_count: 0,
            sentence_start_next: true,
        }
    }

    pub fn committed_raw_text(&self) -> String {
        self.committed_all.join(" ")
    }

    /// Feed a decode of the audio from `snapshot_start_sample` up to
    /// `snapshot_end_sample` (`words` with timestamps relative to the start).
    /// Returns newly confirmed raw words ready for live preview or live typing.
    pub fn update(
        &mut self,
        snapshot_start_sample: usize,
        snapshot_end_sample: usize,
        words: &[TimedWord],
    ) -> Vec<String> {
        // After an overrun the recorder supplies its newest window. A repeated
        // word after a long pause must not match stale context from before it.
        if snapshot_start_sample > self.decode_start_sample {
            self.decode_start_sample = snapshot_start_sample;
            self.context
                .retain(|w| w.end > snapshot_start_sample as f32 / SAMPLE_RATE as f32);
            self.prev_words
                .retain(|w| w.end > snapshot_start_sample as f32 / SAMPLE_RATE as f32);
        }
        let base_sec = snapshot_start_sample as f32 / SAMPLE_RATE as f32;
        let abs_words: Vec<TimedWord> = words
            .iter()
            .map(|w| TimedWord {
                word: w.word.clone(),
                start: w.start + base_sec,
                end: w.end + base_sec,
            })
            .collect();

        let remaining = strip_already_committed(&abs_words, &self.context, self.last_committed_end_sec);

        if self.prev_words.is_empty() {
            self.prev_words = remaining;
            return Vec::new();
        }

        // LocalAgreement-2: confirm longest common normalized prefix between previous and current decode,
        // holding back the trailing word of `remaining` until a following word, a pause or stop confirms it.
        let mut agree = 0usize;
        let end_sec = snapshot_end_sample as f32 / SAMPLE_RATE as f32;
        let settled = remaining.last().is_some_and(|w| w.end + 1.5 <= end_sec);
        let held = if settled { 0 } else { 1 };
        let limit = self.prev_words.len().min(remaining.len().saturating_sub(held));
        while agree < limit {
            if norm_word(&self.prev_words[agree].word) == norm_word(&remaining[agree].word) {
                agree += 1;
            } else {
                break;
            }
        }

        let mut confirmed = Vec::new();
        if agree > 0 {
            for w in &remaining[..agree] {
                confirmed.push(w.word.clone());
                self.context.push(w.clone());
                self.committed_all.push(w.word.clone());
                self.last_committed_end_sec = self.last_committed_end_sec.max(w.end);
                self.committed_count += 1;

                // Keep a second of confirmed speech so decoding starts with
                // context even when a word straddles a Parakeet frame.
                let end = (w.end * SAMPLE_RATE as f32) as usize;
                if ends_sentence(&w.word) || end >= self.decode_start_sample + 6 * SAMPLE_RATE {
                    let overlap = if ends_sentence(&w.word) {
                        SAMPLE_RATE / 12
                    } else {
                        SAMPLE_RATE
                    };
                    let next = end.saturating_sub(overlap);
                    if next > self.decode_start_sample {
                        self.decode_start_sample = next;
                        self.context.retain(|word| word.end > next as f32 / SAMPLE_RATE as f32);
                    }
                }
            }
            self.prev_words = remaining[agree..].to_vec();
        } else {
            self.prev_words = remaining;
        }
        confirmed
    }

    /// Combine committed text with the stop-time tail decode without dropping genuine repeated words.
    pub fn combine_final_raw(&self, tail_start_sample: usize, tail_words: &[TimedWord]) -> String {
        let base_sec = tail_start_sample as f32 / SAMPLE_RATE as f32;
        let abs_tail: Vec<TimedWord> = tail_words
            .iter()
            .map(|w| TimedWord {
                word: w.word.clone(),
                start: w.start + base_sec,
                end: w.end + base_sec,
            })
            .collect();
        let rest = strip_already_committed(&abs_tail, &self.context, self.last_committed_end_sec);
        let mut all = self.committed_all.clone();
        for w in rest {
            all.push(w.word);
        }
        all.join(" ")
    }

    /// Format a confirmed batch for incremental live typing (preserving capitalization & spoken punctuation).
    pub fn format_live_chunk(&mut self, confirmed: &[String], needs_leading_space: bool) -> String {
        if confirmed.is_empty() {
            return String::new();
        }
        let joined = confirmed.join(" ");
        let mut text = apply_spoken_punctuation(&joined);
        text = tidy_spacing(&text);
        if text.is_empty() {
            return String::new();
        }
        // Apply sentence-start capitalization when starting a new sentence
        if self.sentence_start_next {
            let mut chars = text.chars();
            if let Some(first) = chars.next() {
                text = first.to_uppercase().collect::<String>() + chars.as_str();
            }
        }
        // Track whether next chunk starts a new sentence
        self.sentence_start_next = text.ends_with(['.', '!', '?', '\n']);
        if needs_leading_space && !text.starts_with(['.', ',', '?', '!', ';', ':', '\n', ' ']) {
            format!(" {text}")
        } else {
            text
        }
    }
}

/// Detect whether the opening words of a live take look like a voice command or snippet
/// so live typing defers cleanly and lets the full-take polish pipeline execute it on release.
pub fn looks_like_command_start(text: &str, snippets: &HashMap<String, String>) -> bool {
    let norm = normalize_trigger(text);
    if norm.is_empty() {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "snippet",
        "scratch",
        "delete that",
        "undo that",
        "correct ",
        "replace ",
        "change ",
        "camel case",
        "snake case",
        "kebab case",
        "pascal case",
        "screaming snake",
        "make a bullet",
        "make a bolded",
        "make a numbered",
        "start a bullet",
        "start a numbered",
        "bulleted list",
        "numbered list",
        "heading ",
        "new paragraph",
        "new line",
        "make this shorter",
        "make it shorter",
        "make it more professional",
        "make this more professional",
    ];
    for &p in PREFIXES {
        if norm.starts_with(p) || p.starts_with(&norm) && norm.len() >= 4 {
            return true;
        }
    }
    for trigger in snippets.keys() {
        if norm == *trigger || trigger.starts_with(&norm) || norm.starts_with(trigger) {
            return true;
        }
    }
    false
}

fn strip_already_committed(words: &[TimedWord], context: &[TimedWord], last_end_sec: f32) -> Vec<TimedWord> {
    if context.is_empty() {
        return words.to_vec();
    }
    // A slide can split the first word, and timestamps can shift slightly.
    // Match the longest recent suffix near the old boundary, breaking ties
    // by time so a genuine repetition after the boundary survives.
    let mut best = None;
    let mut longest = 0;
    let mut nearest = f32::INFINITY;
    for (i, word) in words.iter().enumerate() {
        let drift = (word.end - last_end_sec).abs();
        // Parakeet can move an agreed word several 80 ms frames.
        if drift > 0.48 {
            continue;
        }
        let matched = context
            .iter()
            .rev()
            .zip(words[..=i].iter().rev())
            .take_while(|(a, b)| norm_word(&a.word) == norm_word(&b.word))
            .count();
        if matched > longest || (matched > 0 && matched == longest && drift < nearest) {
            best = Some(i + 1);
            nearest = drift;
            longest = matched;
        }
    }
    let skip = best.unwrap_or_else(|| words.partition_point(|w| w.end <= last_end_sec + 0.02));
    words[skip..].to_vec()
}

fn norm_word(w: &str) -> String {
    w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'')
        .to_ascii_lowercase()
}

fn ends_sentence(w: &str) -> bool {
    let t = w.trim();
    t.ends_with('.') || t.ends_with('?') || t.ends_with('!')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tw(word: &str, start: f32, end: f32) -> TimedWord {
        TimedWord {
            word: word.into(),
            start,
            end,
        }
    }

    #[test]
    fn clipped_context_and_shifted_frame_keep_the_real_repeat() {
        let old = [tw("children", 4.9, 5.4), tw("played", 5.5, 6.0)];
        let new = [tw("dren", 5.1, 5.4), tw("played", 5.5, 6.32), tw("played", 6.33, 6.4)];
        let rest = strip_already_committed(&new, &old, 6.0);
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].start, 6.33);
    }

    #[test]
    fn minute_without_punctuation_keeps_confirming_and_preserves_repeats() {
        let mut c = StreamCommitter::new();
        let mut typed = Vec::new();
        let words: Vec<_> = (0..120).map(|i| format!("word{}", i / 2)).collect();
        let snapshot = |anchor: usize, count: usize| {
            let base = anchor as f32 / SAMPLE_RATE as f32;
            words[..count]
                .iter()
                .enumerate()
                .filter_map(|(i, word)| {
                    let start = i as f32 * 0.5 - base;
                    (start >= 0.0).then(|| tw(word, start, start + 0.4))
                })
                .collect::<Vec<_>>()
        };
        for n in 1..=120 {
            let anchor = c.decode_start_sample;
            assert!(n * SAMPLE_RATE / 2 - anchor <= 10 * SAMPLE_RATE);
            typed.extend(c.update(anchor, n * SAMPLE_RATE / 2, &snapshot(anchor, n)));
            assert_eq!(typed, words[..n - 1]);
        }
        let anchor = c.decode_start_sample;
        assert_eq!(c.combine_final_raw(anchor, &snapshot(anchor, 120)), words.join(" "));
    }

    #[test]
    fn overrun_drops_stale_agreement_and_resumes_on_new_audio() {
        let mut c = StreamCommitter::new();
        c.update(0, SAMPLE_RATE, &[tw("again", 0.0, 0.3)]);
        let anchor = 12 * SAMPLE_RATE;
        let fresh = [tw("again", 9.0, 9.3), tw("today", 9.4, 9.8)];
        let end = anchor + 10 * SAMPLE_RATE;
        assert!(c.update(anchor, end, &fresh).is_empty());
        assert_eq!(c.decode_start_sample, anchor);
        assert_eq!(c.update(anchor, end, &fresh), ["again"]);
    }

    #[test]
    fn committer_confirms_via_local_agreement_and_advances_on_sentence_end() {
        let mut c = StreamCommitter::new();
        assert!(
            c.update(
                0,
                SAMPLE_RATE,
                &[tw("Hello", 0.0, 0.3), tw("world.", 0.3, 0.7), tw("Next", 0.8, 1.0)]
            )
            .is_empty()
        );
        let confirmed = c.update(
            0,
            2 * SAMPLE_RATE,
            &[
                tw("Hello", 0.0, 0.3),
                tw("world.", 0.3, 0.7),
                tw("Next", 0.8, 1.0),
                tw("sentence", 1.0, 1.4),
            ],
        );
        assert_eq!(confirmed, vec!["Hello", "world.", "Next"]);
        assert!(c.decode_start_sample > 0);
        let final_raw = c.combine_final_raw(
            c.decode_start_sample,
            &[tw("Next", 0.1, 0.3), tw("sentence", 0.3, 0.7), tw("here.", 0.7, 1.0)],
        );
        assert_eq!(final_raw, "Hello world. Next sentence here.");
    }

    #[test]
    fn pause_confirms_the_last_word() {
        let mut c = StreamCommitter::new();
        let words = [tw("third", 0.2, 0.6), tw("one.", 0.7, 1.0)];
        c.update(0, SAMPLE_RATE, &words);
        assert_eq!(c.update(0, 2 * SAMPLE_RATE, &words), ["third"]);
        assert_eq!(c.update(0, 3 * SAMPLE_RATE, &words), ["one."]);

    }

    #[test]
    fn command_start_defers_live_typing_for_snippets_and_commands() {
        let mut snippets = HashMap::new();
        snippets.insert("work email".into(), "alex@example.com".into());
        assert!(looks_like_command_start("snippet work", &snippets));
        assert!(looks_like_command_start("work email", &snippets));
        assert!(looks_like_command_start("scratch that", &snippets));
        assert!(looks_like_command_start("snake case user", &snippets));
        assert!(!looks_like_command_start("Hello everyone how are you", &snippets));
    }
}
