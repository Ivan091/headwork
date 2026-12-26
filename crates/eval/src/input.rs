//! What is typed into the pane. The process host appends it to the file that is standard input, so the end of the file is
//! not the end of the input.

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::Duration;

use headwork_core::exit::EXIT_COMMAND;

/// How often a read at the end of the input is tried again.
const POLL: Duration = Duration::from_millis(100);

/// A line typed into the pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Line {
    /// The command that ends a session, whatever it waits for.
    Exit,
    /// Anything else that holds something.
    Text(String),
}

/// The lines typed into the pane.
#[derive(Debug)]
pub(crate) struct Typed {
    lines: Receiver<Line>,
    held: VecDeque<Line>,
}

impl Typed {
    /// Starts reading `input`, which may grow after a read found its end.
    pub(crate) fn read(mut input: impl Read + Send + 'static) -> Self {
        let (send, lines) = channel();
        drop(thread::spawn(move || {
            let mut pending = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                let read = input.read(&mut buffer).unwrap_or(0);
                if read == 0 {
                    thread::sleep(POLL);
                    continue;
                }
                pending.extend_from_slice(buffer.get(..read).unwrap_or_default());
                while let Some(end) = pending.iter().position(|&byte| byte == b'\n') {
                    let line: Vec<u8> = pending.drain(..=end).collect();
                    let Some(line) = typed(&String::from_utf8_lossy(&line)) else {
                        continue;
                    };
                    if send.send(line).is_err() {
                        return;
                    }
                }
            }
        }));
        Self {
            lines,
            held: VecDeque::new(),
        }
    }

    /// The next line; `None` when `within` passes first.
    pub(crate) fn line(&mut self, within: Option<Duration>) -> Option<Line> {
        self.held.pop_front().or_else(|| {
            within
                .map_or_else(
                    || {
                        self.lines
                            .recv()
                            .map_err(|_| RecvTimeoutError::Disconnected)
                    },
                    |within| self.lines.recv_timeout(within),
                )
                .ok()
        })
    }

    /// The next line typed or, failing that, the one in the file `answer`, which is read and deleted; `None` when the
    /// input ended.
    pub(crate) fn line_or_file(&mut self, answer: &Path) -> std::io::Result<Option<Line>> {
        loop {
            if let Some(line) = self.held.pop_front() {
                return Ok(Some(line));
            }
            match self.lines.recv_timeout(POLL) {
                Ok(line) => return Ok(Some(line)),
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if let Some(text) = take_file(answer)?
                && let Some(line) = typed(&text)
            {
                return Ok(Some(line));
            }
        }
    }

    /// Whether `/exit` has been typed, which ends a session in the middle of a call too. Every other line stays for
    /// [`Typed::line`].
    pub(crate) fn asked_to_exit(&mut self) -> bool {
        self.held.extend(self.lines.try_iter());
        self.held.contains(&Line::Exit)
    }
}

/// Reads and deletes `path`; `None` when there is none.
pub(crate) fn take_file(path: &Path) -> std::io::Result<Option<String>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    std::fs::remove_file(path)?;
    Ok(Some(text))
}

/// What a line says once its control characters, such as the keys of the exit ladder, are stripped.
fn typed(line: &str) -> Option<Line> {
    let text = line.chars().filter(|c| !c.is_control()).collect::<String>();
    match text.trim() {
        "" => None,
        EXIT_COMMAND => Some(Line::Exit),
        text => Some(Line::Text(text.to_owned())),
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use std::collections::VecDeque;
    use std::io::Read;
    use std::time::Duration;

    use super::{Line, Typed};

    /// Gives one chunk a read; an empty chunk is the end of a file that grows later.
    struct Growing(VecDeque<&'static str>);

    impl Read for Growing {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let chunk = self.0.pop_front().unwrap_or_default().as_bytes();
            let mut rest = chunk;
            rest.read(buffer)
        }
    }

    #[test]
    fn lines_written_after_the_end_of_the_file_are_read_and_the_exit_ladder_is_an_exit() {
        let chunks = [
            "",
            "Ye",
            "",
            "s\n",
            "",
            "\u{1b}\u{15}\n",
            "\u{1b}\u{15}/exit\r\n",
        ];
        let mut typed = Typed::read(Growing(chunks.into()));
        let within = Some(Duration::from_secs(30));
        assert_eq!(
            typed.line(within),
            Some(Line::Text("Yes".to_owned())),
            "across reads"
        );
        assert_eq!(
            typed.line(within),
            Some(Line::Exit),
            "the empty line is skipped"
        );
        assert_eq!(
            typed.line(Some(Duration::from_millis(50))),
            None,
            "nothing more"
        );
    }

    #[test]
    fn an_answer_file_is_read_once_and_deleted_and_a_typed_line_still_wins() {
        let dir = crate::test_tmp::tempdir();
        let answer = dir.path().join("app-thing");
        std::fs::write(&answer, "  Yes\n").unwrap();
        let mut typed = Typed::read(Growing([].into()));
        assert_eq!(
            typed.line_or_file(&answer).unwrap(),
            Some(Line::Text("Yes".to_owned())),
            "trimmed"
        );
        assert!(!answer.exists(), "deleted");
        std::fs::write(&answer, "No").unwrap();
        let mut typed = Typed::read(Growing(["/exit\n"].into()));
        assert_eq!(
            typed.line_or_file(&answer).unwrap(),
            Some(Line::Exit),
            "typed"
        );
    }

    #[test]
    fn looking_for_an_exit_keeps_the_lines_before_it() {
        let mut typed = Typed::read(Growing(["go on\n", "/exit\n"].into()));
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !typed.asked_to_exit() {
            assert!(std::time::Instant::now() < deadline, "the exit arrives");
            std::thread::sleep(Duration::from_millis(10));
        }
        let within = Some(Duration::from_secs(1));
        assert_eq!(
            typed.line(within),
            Some(Line::Text("go on".to_owned())),
            "kept"
        );
        assert_eq!(typed.line(within), Some(Line::Exit), "in order");
    }
}
