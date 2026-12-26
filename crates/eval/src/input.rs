//! What is typed into the pane. The process host appends it to the file that is standard input, so the end of the file is
//! not the end of the input.

use std::io::Read as _;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::Duration;

/// How often a read at the end of the input is tried again.
const POLL: Duration = Duration::from_millis(100);

/// The lines typed into the pane, control characters stripped.
#[derive(Debug)]
pub(crate) struct Typed {
    lines: Receiver<String>,
}

impl Typed {
    /// Starts reading standard input.
    pub(crate) fn read() -> Self {
        let (send, lines) = channel();
        drop(thread::spawn(move || {
            let mut pending = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                let read = std::io::stdin().lock().read(&mut buffer).unwrap_or(0);
                if read == 0 {
                    thread::sleep(POLL);
                    continue;
                }
                pending.extend_from_slice(buffer.get(..read).unwrap_or_default());
                while let Some(end) = pending.iter().position(|&byte| byte == b'\n') {
                    let line: Vec<u8> = pending.drain(..=end).collect();
                    if send.send(clean(&String::from_utf8_lossy(&line))).is_err() {
                        return;
                    }
                }
            }
        }));
        Self { lines }
    }

    /// The next line that holds anything; `None` when `within` passes first.
    pub(crate) fn line(&self, within: Option<Duration>) -> Option<String> {
        loop {
            let line = within
                .map_or_else(
                    || {
                        self.lines
                            .recv()
                            .map_err(|_| RecvTimeoutError::Disconnected)
                    },
                    |within| self.lines.recv_timeout(within),
                )
                .ok()?;
            if !line.is_empty() {
                return Some(line);
            }
        }
    }
}

fn clean(line: &str) -> String {
    line.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn the_keys_of_the_exit_ladder_are_stripped() {
        assert_eq!(clean("\u{1b}\u{15}/exit\r\n"), "/exit", "escape and ctrl-u");
    }
}
