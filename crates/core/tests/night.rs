//! The night trigger: the window across midnight, inside a day, empty, and the switch over both; and the moves that end
//! an item's night approval.

use headwork_core::backlog::MoveKind;
use headwork_core::guard::ask::is_review_header;
use headwork_core::night::{
    NightPhase, NightSwitch, batch_released, batches_ask, ends_night_approval, night_active,
};

#[test]
fn the_window_and_the_switch_decide_whether_night_is_on() {
    let cases: [(u8, u8, u8, Option<NightSwitch>, bool); 16] = [
        (23, 23, 7, None, true),
        (0, 23, 7, None, true),
        (6, 23, 7, None, true),
        (7, 23, 7, None, false),
        (12, 23, 7, None, false),
        (22, 23, 7, None, false),
        (9, 9, 9, None, false),
        (3, 5, 5, None, false),
        (1, 1, 6, None, true),
        (5, 1, 6, None, true),
        (6, 1, 6, None, false),
        (0, 1, 6, None, false),
        (12, 23, 7, Some(NightSwitch::On), true),
        (2, 23, 7, Some(NightSwitch::Off), false),
        (12, 9, 9, Some(NightSwitch::On), true),
        (23, 23, 7, Some(NightSwitch::Off), false),
    ];
    for (hour, from, until, switch, expected) in cases {
        assert_eq!(
            night_active(hour, from, until, switch),
            expected,
            "hour {hour}, window {from}..{until}, switch {switch:?}"
        );
    }
}

#[test]
fn the_switch_reads_and_prints_its_word() {
    assert_eq!(NightSwitch::parse("on"), Some(NightSwitch::On), "on");
    assert_eq!(NightSwitch::parse("off"), Some(NightSwitch::Off), "off");
    assert_eq!(NightSwitch::parse("maybe"), None, "other words");
    assert_eq!(NightSwitch::On.as_str(), "on", "printed");
}

#[test]
fn only_an_end_a_return_to_the_backlog_or_a_new_analysis_ends_the_approval() {
    let cases = [
        (MoveKind::Add, false),
        (MoveKind::Start, false),
        (MoveKind::EarlyStart, false),
        (MoveKind::Relink, false),
        (MoveKind::Respawn, false),
        (MoveKind::Finish, true),
        (MoveKind::MergeFinish, true),
        (MoveKind::Block, false),
        (MoveKind::Unblock, false),
        (MoveKind::Cancel, true),
        (MoveKind::Reopen, true),
        (MoveKind::Unfinish, false),
        (MoveKind::Unlink, false),
        (MoveKind::Analyze, true),
        (MoveKind::Analysis, false),
        (MoveKind::Later, true),
    ];
    for (kind, expected) in cases {
        assert_eq!(ends_night_approval(kind), expected, "{kind:?}");
    }
}

#[test]
fn only_a_review_ask_at_night_is_batched() {
    let cases = [
        ("Review", true, true),
        ("review", true, true),
        (" Review ", true, true),
        ("Review", false, false),
        ("Close", true, false),
        ("Question", true, false),
        ("", true, false),
        ("Reviews", true, false),
    ];
    for (header, night, expected) in cases {
        assert_eq!(
            batches_ask(header, night),
            expected,
            "header {header:?}, night {night}"
        );
    }
}

#[test]
fn a_batched_asks_reminder_is_released_by_one_rule() {
    use NightPhase::{Active, Over, SwitchedOff};
    let cases = [
        (Active, Some(9), false, 3, 22, 7, false),
        (Active, Some(9), true, 3, 22, 7, false),
        (Active, None, false, 3, 22, 7, false),
        (Over, Some(9), false, 8, 0, 7, false),
        (Over, Some(9), false, 9, 0, 7, false),
        (Over, Some(9), false, 10, 0, 7, true),
        (Over, Some(9), true, 8, 0, 7, true),
        (Over, Some(23), false, 7, 22, 7, true),
        (Over, None, false, 7, 22, 7, true),
        (Over, Some(6), false, 7, 0, 7, true),
        (SwitchedOff, Some(9), false, 3, 0, 7, true),
        (SwitchedOff, None, false, 3, 0, 7, true),
    ];
    for (night, push, pushed, hour, from, until, expected) in cases {
        assert_eq!(
            batch_released(night, push, pushed, hour, from, until),
            expected,
            "{night:?}, push {push:?}, pushed since {pushed}, hour {hour}, night {from}..{until}"
        );
    }
}

#[test]
fn the_review_header_ignores_case_and_padding_only() {
    assert!(is_review_header(" REVIEW "), "padded");
    assert!(!is_review_header("Reviews"), "longer");
    assert!(!is_review_header(""), "empty");
}
