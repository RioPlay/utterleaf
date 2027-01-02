//! Turn shortcut edges into start and finish. Desktops report a chord made only
//! of modifiers (such as Ctrl+Super) when it is let go, and never send a
//! release, so a second press must also finish a take.
use std::time::{Duration, Instant};

const TAP: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Up,
    Held(Instant),
    Locked,
}

pub struct Press {
    /// A shorter hold than this keeps recording until the next press.
    tap: Duration,
    state: State,
}

#[derive(Debug, PartialEq)]
pub enum Act {
    Start,
    Finish,
}

impl Press {
    pub fn new(mode: &str) -> Self {
        let tap = match mode {
            "hold" => Duration::ZERO,
            "toggle" => Duration::MAX,
            _ => TAP,
        };
        Self {
            tap,
            state: State::Up,
        }
    }

    pub fn edge(&mut self, down: bool, listening: bool, now: Instant) -> Option<Act> {
        match (down, self.state) {
            (true, State::Held(_) | State::Locked) if listening => {
                self.state = State::Up;
                Some(Act::Finish)
            }
            (true, _) => {
                self.state = State::Held(now);
                Some(Act::Start)
            }
            (false, State::Held(since)) if now.duration_since(since) < self.tap => {
                self.state = State::Locked;
                None
            }
            (false, State::Held(_)) => {
                self.state = State::Up;
                Some(Act::Finish)
            }
            (false, _) => None,
        }
    }

    pub fn locked(&self) -> bool {
        self.state == State::Locked
    }

    pub fn reset(&mut self) {
        self.state = State::Up;
    }
}

/// True for triggers such as "Ctrl+Meta", which cannot be held.
pub fn modifiers_only(trigger: &str) -> bool {
    const MODIFIERS: [&str; 7] = ["ctrl", "control", "shift", "alt", "meta", "super", "logo"];
    trigger
        .split('+')
        .all(|part| MODIFIERS.contains(&part.trim().to_lowercase().as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_tap_and_release_free_chords_each_finish_once() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut press = Press::new("hybrid");
        // Hold to talk.
        assert_eq!(press.edge(true, false, at(0)), Some(Act::Start));
        assert_eq!(press.edge(false, true, at(900)), Some(Act::Finish));
        // Tap to lock, tap to finish. The last release does nothing.
        assert_eq!(press.edge(true, false, at(2000)), Some(Act::Start));
        assert_eq!(press.edge(false, true, at(2100)), None);
        assert!(press.locked());
        assert_eq!(press.edge(true, true, at(5000)), Some(Act::Finish));
        assert_eq!(press.edge(false, true, at(5900)), None);
        // Ctrl+Super sends presses only.
        assert_eq!(press.edge(true, false, at(8000)), Some(Act::Start));
        assert_eq!(press.edge(true, true, at(9000)), Some(Act::Finish));
        // A take that ended by itself does not swallow the next press.
        assert_eq!(press.edge(true, false, at(10000)), Some(Act::Start));
        assert_eq!(press.edge(true, false, at(11000)), Some(Act::Start));
    }

    #[test]
    fn hold_mode_never_locks_and_toggle_mode_always_does() {
        let now = Instant::now();
        let mut hold = Press::new("hold");
        hold.edge(true, false, now);
        assert_eq!(hold.edge(false, true, now), Some(Act::Finish));
        let mut toggle = Press::new("toggle");
        toggle.edge(true, false, now);
        assert_eq!(
            toggle.edge(false, true, now + Duration::from_secs(60)),
            None
        );
        assert!(toggle.locked());
    }

    #[test]
    fn recognizes_chords_that_cannot_be_held() {
        assert!(modifiers_only("Ctrl+Meta"));
        assert!(modifiers_only("Meta+Control"));
        assert!(!modifiers_only("Ctrl+Shift+U"));
        assert!(!modifiers_only("F8"));
    }
}
