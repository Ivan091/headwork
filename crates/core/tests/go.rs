//! The moves that end an item's go.

use headwork_core::backlog::MoveKind;

#[test]
fn only_an_end_a_return_to_the_backlog_or_a_new_analysis_ends_the_go() {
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
        assert_eq!(kind.ends_go(), expected, "{kind:?}");
    }
}
