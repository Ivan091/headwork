//! This process's own standard handles, kept out of the programs it starts.
//!
//! Windows passes every inheritable handle of a process to each child that std starts, also a child whose standard
//! streams are null or a log file. A caller's output pipe arrives inheritable, so a program that lives on would hold it
//! open and the caller would see no end of output. Elsewhere there is nothing to do.

/// Replaces each standard handle that is not a terminal with a copy children do not inherit, and closes the original.
///
/// Call it first in `main`, before any thread or child starts. A handle that is missing or cannot be duplicated stays as
/// it is, so a failure never fails the command. `Stdio::inherit()` keeps working: std makes its own copy for that child.
#[cfg_attr(
    not(windows),
    expect(
        clippy::missing_const_for_fn,
        reason = "only the Windows body has work to do"
    )
)]
pub fn keep_from_children() {
    #[cfg(windows)]
    windows::keep_from_children();
}

#[cfg(windows)]
mod windows {
    use std::io::IsTerminal;
    use std::os::windows::io::{AsHandle, AsRawHandle, IntoRawHandle};

    use filedescriptor::{FileDescriptor, StdioDescriptor};

    pub(super) fn keep_from_children() {
        let originals = [
            replace(&std::io::stdin(), StdioDescriptor::Stdin),
            replace(&std::io::stdout(), StdioDescriptor::Stdout),
            replace(&std::io::stderr(), StdioDescriptor::Stderr),
        ];
        close_each_once(originals.into_iter().flatten());
    }

    fn replace(
        stream: &(impl IsTerminal + AsHandle + AsRawHandle),
        which: StdioDescriptor,
    ) -> Option<FileDescriptor> {
        if stream.is_terminal() || stream.as_handle().try_clone_to_owned().is_err() {
            return None;
        }
        FileDescriptor::redirect_stdio(stream, which).ok()
    }

    fn close_each_once(originals: impl Iterator<Item = FileDescriptor>) {
        let mut closed = Vec::new();
        for original in originals {
            let raw = original.as_raw_handle();
            if closed.contains(&raw) {
                let _closed_already = original.into_raw_handle();
            } else {
                closed.push(raw);
                drop(original);
            }
        }
    }
}
