//! Files handed to the user, written so that one click opens them.
//!
//! A command's own output is linked with an OSC 8 hyperlink, the only link the Zellij terminal opens; text a model reads
//! takes the `<file:///...>` form instead ([`autolink`]).

use std::fmt::Write as _;
use std::io::IsTerminal as _;
use std::path::Path;

use headwork_adapters::runtime::ENV_FORCE_HYPERLINK;

/// `path` with one kind of slash. Backslashes are separators only in a path written as Windows writes one (a drive or a
/// share); elsewhere they are part of a file's name.
fn slashed(path: &str) -> String {
    let drive = matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic());
    if drive || path.starts_with(r"\\") {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    }
}

/// The `file:` URL of the absolute `path`, percent-encoded.
#[must_use]
pub fn file_url(path: &str) -> String {
    let path = slashed(path);
    let mut url = String::from(if path.starts_with("//") {
        "file:"
    } else if path.starts_with('/') {
        "file://"
    } else {
        "file:///"
    });
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            url.push(char::from(byte));
        } else {
            let _written = write!(url, "%{byte:02X}");
        }
    }
    url
}

/// Whether escape codes go to an output: `force` (the value of `FORCE_HYPERLINK`) decides when it is set and not empty,
/// `0` and `false` turning links off; else they go to a terminal only.
#[must_use]
fn links_on(force: Option<&str>, terminal: bool) -> bool {
    match force {
        None | Some("") => terminal,
        Some(value) => !matches!(value, "0" | "false"),
    }
}

/// `path` as a command prints it: an OSC 8 link to `target` when `linked`, else the plain path.
#[must_use]
fn printed(path: &str, target: &str, linked: bool) -> String {
    let shown = slashed(path);
    if linked {
        format!("\x1b]8;;{}\x1b\\{shown}\x1b]8;;\x1b\\", file_url(target))
    } else {
        shown
    }
}

fn absolute(path: &Path) -> String {
    std::path::absolute(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// `path` for a line on standard output that hands the user the file.
#[must_use]
pub fn for_stdout(path: &Path) -> String {
    let force = std::env::var_os(ENV_FORCE_HYPERLINK);
    let linked = links_on(
        force
            .as_deref()
            .map(|value| value.to_string_lossy())
            .as_deref(),
        std::io::stdout().is_terminal(),
    );
    let mut given = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        given = given.replace('\\', "/");
    }
    printed(&given, &absolute(path), linked)
}

/// `path` as a `<file:///...>` autolink, for text a model reads and passes on.
#[must_use]
pub fn autolink(path: &Path) -> String {
    format!("<{}>", file_url(&absolute(path)))
}

#[cfg(test)]
mod tests {
    use super::{file_url, links_on, printed};

    #[test]
    fn a_target_is_a_percent_encoded_file_url() {
        for (path, url) in [
            (
                r"C:/Users/User/.headwork\snapshots\a.md",
                "file:///C:/Users/User/.headwork/snapshots/a.md",
            ),
            (
                r"C:\My Files\100% #1.md",
                "file:///C:/My%20Files/100%25%20%231.md",
            ),
            (
                "/Users/me/.headwork/a.md",
                "file:///Users/me/.headwork/a.md",
            ),
            (
                "/Users/me/café a\\b.md",
                "file:///Users/me/caf%C3%A9%20a%5Cb.md",
            ),
            (r"\\server\share\a.md", "file://server/share/a.md"),
        ] {
            assert_eq!(file_url(path), url, "{path}");
        }
    }

    #[test]
    fn the_variable_decides_and_else_the_terminal_does() {
        for (force, terminal, on) in [
            (None, false, false),
            (None, true, true),
            (Some(""), false, false),
            (Some("1"), false, true),
            (Some("0"), true, false),
            (Some("false"), true, false),
        ] {
            assert_eq!(links_on(force, terminal), on, "{force:?} {terminal}");
        }
    }

    #[test]
    fn a_link_shows_the_path_with_one_kind_of_slash() {
        let path = r"C:/home\a b.md";
        assert_eq!(printed(path, path, false), "C:/home/a b.md");
        assert_eq!(
            printed(path, path, true),
            "\x1b]8;;file:///C:/home/a%20b.md\x1b\\C:/home/a b.md\x1b]8;;\x1b\\"
        );
    }
}
