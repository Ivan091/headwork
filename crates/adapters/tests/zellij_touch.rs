//! The touch against a real Zellij: a session made with `attach -b` gets a client under a pty that presses `Ctrl o` and
//! `Esc`, and is still alive afterwards. Skipped where Zellij is not installed.

#![expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]

mod common;

use std::cell::Cell;
use std::time::Duration;

use headwork_adapters::host::zellij::{Cli, Runner, TOUCH_WAIT, parse_clients, parse_sessions};

#[test]
fn a_real_session_shows_a_client_during_the_touch_and_survives_it() {
    let zellij = Cli::locate(None);
    if zellij.run(None, &["--version"]).is_err() {
        return;
    }
    let cwd = common::tempdir();
    let session = format!("hw-touch-test-{}", std::process::id());
    if zellij.attach(&session, cwd.path()).is_err() {
        return;
    }
    let seen = Cell::new(false);
    let mut attached = || {
        let listed = zellij
            .run(None, &["-s", &session, "action", "list-clients"])
            .is_ok_and(|text| !parse_clients(&text).is_empty());
        if listed {
            seen.set(true);
        }
        listed
    };
    let touched = zellij.touch_client(&session, TOUCH_WAIT, &mut attached);
    std::thread::sleep(Duration::from_millis(500));
    let alive = zellij
        .run(None, &["list-sessions", "-n"])
        .is_ok_and(|text| parse_sessions(&text).contains(&session));
    drop(zellij.run(None, &["kill-session", &session]));
    drop(zellij.run(None, &["delete-session", &session]));
    touched.unwrap();
    assert!(seen.get(), "a client was listed during the touch");
    assert!(alive, "the session is alive after the touch");
}
