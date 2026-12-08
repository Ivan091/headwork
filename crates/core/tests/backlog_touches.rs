//! Planned touches: parsing and overlap (`docs/decisions/2026-12-08-touches-shadow-hold.md`).

#![expect(clippy::unwrap_used, reason = "tests")]

use headwork_core::backlog::{TOUCHES_MAX, TouchesError, parse_touches, touches_overlap};

fn list(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

#[test]
fn parsing_normalizes_and_drops_blanks_and_repeats() {
    let parsed = parse_touches(&list(&[
        " ./crates\\store/** ",
        "",
        "crates/store/**",
        "docs/a.md",
    ]))
    .unwrap();
    assert_eq!(
        parsed,
        list(&["crates/store/**", "docs/a.md"]),
        "normalized list"
    );
}

#[test]
fn parsing_refuses_too_many_and_control_characters() {
    let many: Vec<String> = (0..=TOUCHES_MAX).map(|n| format!("f{n}.rs")).collect();
    assert_eq!(parse_touches(&many), Err(TouchesError::TooMany), "too many");
    assert_eq!(
        parse_touches(&list(&["a\u{7}b"])),
        Err(TouchesError::ControlCharacter),
        "control character"
    );
}

#[test]
fn overlap_table() {
    let cases: &[(&[&str], &[&str], bool)] = &[
        (&["crates/store/**"], &["crates/store/src/holds.rs"], true),
        (
            &["crates/store/src/holds.rs"],
            &["crates/store/src/holds.rs"],
            true,
        ),
        (&["crates/store"], &["crates/store/src/holds.rs"], true),
        (&["crates/store/**"], &["crates/core/**"], false),
        (&["docs/*.md"], &["docs/backlog.md"], true),
        (
            &["crates/store/src/a.rs"],
            &["crates/store/src/b.rs"],
            false,
        ),
        (&["crates/storefront"], &["crates/store/src/b.rs"], false),
        (&["**/*.rs"], &["crates/core/**"], true),
        (&[], &["crates/core/**"], false),
    ];
    for (a, b, expected) in cases {
        assert_eq!(
            touches_overlap(&list(a), &list(b)).is_some(),
            *expected,
            "{a:?} against {b:?}"
        );
    }
}
