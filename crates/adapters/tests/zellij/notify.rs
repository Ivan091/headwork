use crate::common;
use crate::support::{
    CLIENTS_HEADER, CLIENTS_ONE, Recorder, host, json_pane, listing, plugin, projects, ready,
    surface, tabbed, tabs,
};
use headwork_adapters::host::{Choice, HostError, TerminalHost};

#[test]
fn a_blocked_title_round_trips_and_a_gone_pane_is_fine() {
    let labels = common::tempdir();
    let choices = [
        Choice {
            id: "good".to_owned(),
            label: "Good".to_owned(),
            key: "1".to_owned(),
        },
        Choice {
            id: "drop".to_owned(),
            label: "2 Drop".to_owned(),
            key: "2".to_owned(),
        },
    ];
    let shown = listing(&[
        plugin(),
        json_pane(3, "demo/sand", Some("claude"), (0, 1, 50, 48), "Idle"),
    ]);
    let recorder = Recorder::answering(&[&shown]);
    host(&recorder, labels.path())
        .show_blocked(&surface(3), "Merge it?", &choices)
        .unwrap();
    let calls = recorder.calls();
    assert_eq!(
        calls.get(1).unwrap(),
        "-s hw action rename-pane --pane-id terminal_3 demo/sand \u{b7} needs you: Merge it? (1 Good \u{b7} 2 Drop)",
        "title"
    );
    assert!(
        calls
            .get(2)
            .unwrap()
            .starts_with("[pane 3] -s hw prompt notify needs you: Merge it?"),
        "notice: {calls:?}"
    );

    let blocked = listing(&[json_pane(
        3,
        "demo/sand \u{b7} needs you: Merge it? (1 Good)",
        Some("claude"),
        (0, 1, 50, 48),
        "Idle",
    )]);
    let cleared = Recorder::answering(&[&blocked]);
    host(&cleared, labels.path())
        .clear_blocked(&surface(3))
        .unwrap();
    assert_eq!(
        cleared.calls().get(1).unwrap(),
        "-s hw action rename-pane --pane-id terminal_3 demo/sand",
        "suffix stripped"
    );

    let plain = Recorder::answering(&[&shown]);
    host(&plain, labels.path())
        .clear_blocked(&surface(3))
        .unwrap();
    assert_eq!(plain.calls().len(), 1, "nothing to strip");

    let missing = Recorder::answering(&[&listing(&[plugin()])]);
    host(&missing, labels.path())
        .show_blocked(&surface(3), "q", &[])
        .unwrap();
    assert_eq!(
        missing.calls().len(),
        1,
        "a pane that is gone needs nothing"
    );

    let no_client = Recorder::answering(&[&shown])
        .then_answering("")
        .then_failing("No user is attached to this session");
    host(&no_client, labels.path())
        .show_blocked(&surface(3), "q", &[])
        .unwrap();
}

#[test]
fn notify_fails_when_no_client_is_attached_but_show_blocked_does_not() {
    let labels = common::tempdir();
    let one = listing(&[json_pane(0, "bash", Some("x"), (0, 1, 50, 48), "Idle")]);
    let recorder = Recorder::answering(&["hw\n", CLIENTS_ONE, &one])
        .then_failing("No user is attached to this session");
    let error = host(&recorder, labels.path()).notify("hi").unwrap_err();
    assert!(
        matches!(&error, HostError::Failed { message, .. } if message.contains("No user is attached")),
        "reported: {error:?}"
    );
}

#[test]
fn a_blocked_pane_marks_its_tab_only_with_project_sessions() {
    let labels = common::tempdir();
    let pane = |title: &str| {
        listing(&[
            plugin(),
            tabbed(
                &json_pane(3, title, Some("claude"), (0, 1, 50, 48), "Idle"),
                1,
            ),
        ])
    };
    let plain = tabs(&[(1, 0, "beta")]);
    let marked = tabs(&[(1, 0, "beta \u{b7} needs you")]);

    let shown = Recorder::answering(&[&pane("w"), "", &plain]);
    projects(&shown, labels.path())
        .show_blocked(&surface(3), "q", &[])
        .unwrap();
    assert!(
        shown
            .calls()
            .contains(&"-s hw action rename-tab-by-id 1 beta \u{b7} needs you".to_owned()),
        "tab marked: {:?}",
        shown.calls()
    );

    let cleared = Recorder::answering(&[&pane("w"), &marked]);
    projects(&cleared, labels.path())
        .clear_blocked(&surface(3))
        .unwrap();
    assert_eq!(
        cleared.calls().last().unwrap(),
        "-s hw action rename-tab-by-id 1 beta",
        "tab restored"
    );

    let off = Recorder::answering(&[&pane("w"), ""]);
    host(&off, labels.path())
        .show_blocked(&surface(3), "q", &[])
        .unwrap();
    assert!(
        !off.calls().iter().any(|call| call.contains("rename-tab")),
        "no tab rename: {:?}",
        off.calls()
    );
}

#[test]
fn a_tab_stays_marked_while_another_pane_of_it_is_blocked() {
    let labels = common::tempdir();
    let shown = listing(&[
        plugin(),
        tabbed(
            &json_pane(
                3,
                "a \u{b7} needs you: q",
                Some("claude"),
                (0, 1, 25, 48),
                "Idle",
            ),
            1,
        ),
        tabbed(
            &json_pane(
                4,
                "b \u{b7} needs you: q",
                Some("claude"),
                (25, 1, 25, 48),
                "Idle",
            ),
            1,
        ),
    ]);
    let recorder = Recorder::answering(&[&shown]);
    projects(&recorder, labels.path())
        .clear_blocked(&surface(3))
        .unwrap();
    let calls = recorder.calls();
    assert_eq!(calls.len(), 2, "list and rename-pane only: {calls:?}");
    assert!(
        !calls.iter().any(|call| call.contains("rename-tab")),
        "tab mark kept: {calls:?}"
    );
}

#[test]
fn clearing_a_blocked_pane_strips_the_tab_mark_even_with_project_sessions_off() {
    let labels = common::tempdir();
    let shown = listing(&[
        plugin(),
        tabbed(
            &json_pane(3, "w", Some("claude"), (0, 1, 50, 48), "Idle"),
            1,
        ),
    ]);
    let marked = tabs(&[(1, 0, "beta \u{b7} needs you")]);
    let recorder = Recorder::answering(&[&shown, &marked]);
    host(&recorder, labels.path())
        .clear_blocked(&surface(3))
        .unwrap();
    assert_eq!(
        recorder.calls().last().unwrap(),
        "-s hw action rename-tab-by-id 1 beta",
        "suffix stripped"
    );
}

fn prompts(recorder: &Recorder) -> Vec<String> {
    recorder
        .calls()
        .into_iter()
        .filter(|call| call.contains("prompt notify"))
        .collect()
}

#[test]
fn notify_goes_to_the_session_that_has_a_client_and_to_no_other() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&[
        "a\nb\nc\n",
        CLIENTS_HEADER,
        CLIENTS_HEADER,
        CLIENTS_ONE,
        &ready(),
    ]);
    host(&recorder, labels.path()).notify("hi").unwrap();
    assert_eq!(
        prompts(&recorder),
        ["[pane 0] -s c prompt notify hi --title headwork --timeout 10s"],
        "only c"
    );
}

#[test]
fn notify_reaches_every_session_with_a_client() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&[
        "a\nb\nc\n",
        CLIENTS_ONE,
        &ready(),
        "",
        CLIENTS_HEADER,
        CLIENTS_ONE,
        &ready(),
    ]);
    host(&recorder, labels.path()).notify("hi").unwrap();
    let sent = prompts(&recorder);
    assert_eq!(sent.len(), 2, "two notices: {sent:?}");
    assert!(sent[0].contains("-s a "), "first: {sent:?}");
    assert!(sent[1].contains("-s c "), "second: {sent:?}");
}

#[test]
fn notify_with_no_client_anywhere_fails_without_a_prompt() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["a\nb\n", CLIENTS_HEADER, CLIENTS_HEADER]);
    let error = host(&recorder, labels.path()).notify("hi").unwrap_err();
    assert!(
        matches!(&error, HostError::Failed { message, .. } if message.contains("No user is attached")),
        "reported: {error:?}"
    );
    assert!(
        prompts(&recorder).is_empty(),
        "no prompt: {:?}",
        recorder.calls()
    );
}

#[test]
fn notify_without_a_session_fails_and_makes_no_further_call() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&[""]);
    host(&recorder, labels.path()).notify("hi").unwrap_err();
    assert_eq!(recorder.calls().len(), 1, "only the listing");
}

#[test]
fn notify_skips_a_session_that_went_away_and_notifies_the_rest() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["a\nb\n"])
        .then_failing("Session 'a' not found")
        .then_answering(CLIENTS_ONE)
        .then_answering(&ready());
    host(&recorder, labels.path()).notify("hi").unwrap();
    let sent = prompts(&recorder);
    assert_eq!(sent.len(), 1, "one notice: {sent:?}");
    assert!(sent[0].contains("-s b "), "to b: {sent:?}");
}

#[test]
fn notify_fails_when_the_only_client_detached_before_the_send() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["a\n", CLIENTS_ONE, &ready()])
        .then_failing("No user is attached to this session to answer the prompt");
    let error = host(&recorder, labels.path()).notify("hi").unwrap_err();
    assert!(
        matches!(&error, HostError::Failed { message, .. } if message.contains("No user is attached")),
        "reported: {error:?}"
    );
}
