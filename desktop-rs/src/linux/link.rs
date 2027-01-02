//! What the tray app and its settings window say to each other, one line at a
//! time over the window's own stdin and stdout. Nothing else can join in.

/// One speech model, as shown in the window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Pack {
    Present,
    #[default]
    Missing,
    /// Percent complete.
    Downloading(u8),
    Failed,
}

pub const MODELS: [&str; 2] = ["parakeet-v2", "parakeet-v3"];

#[derive(Clone, Debug, PartialEq)]
pub enum ToWindow {
    State {
        /// The shortcut as the desktop describes it, or empty.
        keys: String,
        problem: String,
        /// In the order of `MODELS`.
        packs: [Pack; 2],
    },
    /// Come to the front, with the desktop's permission to do so.
    Present(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToApp {
    Saved,
    Shortcut,
    /// An index into `MODELS`.
    Download(usize),
}

impl Pack {
    fn line(self) -> String {
        match self {
            Pack::Present => "present".into(),
            Pack::Missing => "missing".into(),
            Pack::Failed => "failed".into(),
            Pack::Downloading(percent) => percent.to_string(),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "present" => Pack::Present,
            "missing" => Pack::Missing,
            "failed" => Pack::Failed,
            percent => Pack::Downloading(percent.parse().ok()?),
        })
    }
}

impl ToWindow {
    pub fn line(&self) -> String {
        let plain = |text: &str| text.replace(char::is_control, " ");
        match self {
            ToWindow::State {
                keys,
                problem,
                packs: [first, second],
            } => format!(
                "state\t{}\t{}\t{}\t{}\n",
                plain(keys),
                plain(problem),
                first.line(),
                second.line()
            ),
            ToWindow::Present(token) => format!("present\t{}\n", plain(token)),
        }
    }

    pub fn parse(line: &str) -> Option<Self> {
        let parts: Vec<_> = line.trim_end_matches('\n').split('\t').collect();
        match parts[..] {
            ["state", keys, problem, first, second] => Some(ToWindow::State {
                keys: keys.into(),
                problem: problem.into(),
                packs: [Pack::parse(first)?, Pack::parse(second)?],
            }),
            ["present", token] => Some(ToWindow::Present(token.into())),
            _ => None,
        }
    }
}

impl ToApp {
    pub fn line(self) -> String {
        match self {
            ToApp::Saved => "saved\n".into(),
            ToApp::Shortcut => "shortcut\n".into(),
            ToApp::Download(at) => format!("download\t{}\n", MODELS[at]),
        }
    }

    pub fn parse(line: &str) -> Option<Self> {
        match line.trim_end_matches('\n') {
            "saved" => Some(ToApp::Saved),
            "shortcut" => Some(ToApp::Shortcut),
            line => {
                let model = line.strip_prefix("download\t")?;
                let at = MODELS.iter().position(|known| *known == model)?;
                Some(ToApp::Download(at))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_round_trip_and_unknown_ones_are_ignored() {
        let state = |keys: &str| ToWindow::State {
            keys: keys.into(),
            problem: String::new(),
            packs: [Pack::Downloading(42), Pack::Failed],
        };
        assert_eq!(
            ToWindow::parse(&state("Ctrl+A").line()),
            Some(state("Ctrl+A"))
        );
        // A description cannot forge another field or line.
        assert_eq!(
            ToWindow::parse(&state("a\tb\nc").line()),
            Some(state("a b c"))
        );
        for ask in [ToApp::Saved, ToApp::Shortcut, ToApp::Download(1)] {
            assert_eq!(ToApp::parse(&ask.line()), Some(ask));
        }
        assert_eq!(ToApp::parse("download\t../evil"), None);
        assert_eq!(ToWindow::parse("state\ta"), None);
    }
}
