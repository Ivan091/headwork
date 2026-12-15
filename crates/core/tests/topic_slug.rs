//! `topic_slug` and the builders made from it (the topic-names decision in `docs/decisions`).

use headwork_core::Slug;
use headwork_core::backlog::{
    analysis_slug, child_id_prefix, child_slug, item_id_prefix, item_slug, plan_file_name,
    topic_slug,
};
use proptest::prelude::*;

#[test]
fn a_topic_slug_keeps_the_topic_words_of_the_title() {
    let cases = [
        ("Better session names", "headwork", "better-session-names"),
        (
            "Analysis, read only: do we need the me-studio web UI",
            "me-studio",
            "web-ui",
        ),
        (
            "Voyager library 8: volcanoes topic sound, rule in recipe and test",
            "me-sim",
            "voyager-library-8-volcanoes",
        ),
        (
            "Explore whether the in-progress WIP limit",
            "headwork",
            "in-progress-wip-limit",
        ),
        (
            "Make it possible to run several console instances and several desk in\u{2026}",
            "headwork",
            "run-several-console-instances",
        ),
        (
            "Fix the lock, add a retry",
            "headwork",
            "fix-lock-add-retry",
        ),
    ];
    for (title, project, want) in cases {
        assert_eq!(topic_slug(title, "ignored text", project), want, "{title}");
    }
}

#[test]
fn a_topic_slug_cuts_at_a_word_and_at_32_characters() {
    assert_eq!(
        topic_slug("alphabetical configuration management subsystem", "", "x"),
        "alphabetical-configuration"
    );
    assert_eq!(topic_slug(&"w".repeat(50), "", "x"), "w".repeat(32));
    assert_eq!(
        topic_slug("one two three four five six", "", "x"),
        "one-two-three-four"
    );
}

#[test]
fn a_topic_slug_falls_back_to_the_text_and_then_to_nothing() {
    assert_eq!(
        topic_slug("", "Backlog workflow v2: epics!", "headwork"),
        "backlog-workflow-v2-epics"
    );
    assert_eq!(
        topic_slug("  ", "Fix the lock. Then retry", "headwork"),
        "fix-lock"
    );
    assert_eq!(topic_slug("the of and", "", "headwork"), "");
    assert_eq!(
        topic_slug("the of and", "the of and now", "headwork"),
        "the-of-and-now"
    );
    assert_eq!(
        topic_slug("\u{c9}pic fa\u{e7}ade", "", "headwork"),
        "pic-fa-ade"
    );
    assert_eq!(topic_slug("\u{4e2d}\u{6587}", "", "headwork"), "");
    assert_eq!(topic_slug("", "", "headwork"), "");
}

#[test]
fn the_builders_keep_their_prefixes() {
    assert_eq!(
        analysis_slug(767, "Better session names", "", "headwork"),
        "idea-767-better-session-names"
    );
    assert_eq!(
        item_slug(767, "Better session names", "", "headwork"),
        "item-767-better-session-names"
    );
    assert_eq!(
        child_slug(753, 765, "Voyager library 8: volcanoes", "", "me-sim"),
        "e753-765-voyager-library-8-volcanoes"
    );
    assert_eq!(
        plan_file_name(767, "Better session names", "", "headwork"),
        "767-better-session-names.md"
    );
    assert_eq!(item_id_prefix(767), "item-767");
    assert_eq!(child_id_prefix(753, 765), "e753-765");
    assert!(
        item_slug(767, "Better session names", "", "headwork").starts_with(&item_id_prefix(767))
    );
}

proptest! {
    #[test]
    fn every_builder_makes_a_valid_slug(
        title in ".{0,120}",
        text in ".{0,120}",
        project in "[a-z]{1,8}(-[a-z]{1,8}){0,2}",
        id in 1i64..100_000,
    ) {
        let topic = topic_slug(&title, &text, &project);
        prop_assert!(topic.len() <= 32 || topic == headwork_core::backlog::short_slug(&text), "{topic}");
        prop_assert!(Slug::new(analysis_slug(id, &title, &text, &project)).is_ok());
        prop_assert!(Slug::new(item_slug(id, &title, &text, &project)).is_ok());
        prop_assert!(Slug::new(child_slug(id, id + 1, &title, &text, &project)).is_ok());
        let file = plan_file_name(id, &title, &text, &project);
        prop_assert!(Slug::new(file.trim_end_matches(".md")).is_ok(), "{file}");
    }
}
