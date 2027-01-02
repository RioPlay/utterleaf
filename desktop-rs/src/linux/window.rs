//! Runs the settings window as its own program. GTK stays out of the process
//! that records, and a fault in the window cannot end a dictation.
use super::link::{ToApp, ToWindow};
use std::{
    io::{self, BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{Receiver, TryRecvError, channel},
};

/// Lets a new window take focus. The desktop issues one per user action.
pub const TOKEN: &str = "XDG_ACTIVATION_TOKEN";

pub struct Window {
    child: Child,
    input: ChildStdin,
    asks: Receiver<ToApp>,
    sent: Option<ToWindow>,
}

impl Window {
    pub fn open(token: &str) -> io::Result<Self> {
        let program = std::env::current_exe()?.with_file_name("utterleaf-settings");
        Self::spawn(Command::new(program), token)
    }

    fn spawn(mut command: Command, token: &str) -> io::Result<Self> {
        if token.is_empty() {
            command.env_remove(TOKEN);
        } else {
            command.env(TOKEN, token);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(io::Error::other("no pipe to the settings window"));
        };
        let (asked, asks) = channel();
        std::thread::spawn(move || {
            let lines = BufReader::new(output).lines().map_while(Result::ok);
            for ask in lines.filter_map(|line| ToApp::parse(&line)) {
                if asked.send(ask).is_err() {
                    return;
                }
            }
        });
        Ok(Self {
            child,
            input,
            asks,
            sent: None,
        })
    }

    /// Send a state if it changed. A closed window is noticed by `ask`.
    pub fn show(&mut self, state: ToWindow) {
        if self.sent.as_ref() != Some(&state) {
            let _ = self.input.write_all(state.line().as_bytes());
            self.sent = Some(state);
        }
    }

    pub fn present(&mut self, token: &str) {
        let line = ToWindow::Present(token.into()).line();
        let _ = self.input.write_all(line.as_bytes());
    }

    /// The next request, or an error once the window has closed.
    pub fn ask(&mut self) -> io::Result<Option<ToApp>> {
        match self.asks.try_recv() {
            Ok(ask) => Ok(Some(ask)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                let _ = self.child.wait();
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn requests_arrive_and_closing_is_noticed() {
        let mut shell = Command::new("sh");
        // Answers the first state line, then closes.
        shell.args(["-c", "read line; echo junk; echo saved; echo shortcut"]);
        let mut window = Window::spawn(shell, "").unwrap();
        window.present("");
        let (mut asks, until) = (Vec::new(), Instant::now() + Duration::from_secs(5));
        while let Ok(ask) = window.ask() {
            asks.extend(ask);
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(asks, [ToApp::Saved, ToApp::Shortcut]);
    }
}
