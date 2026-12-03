//! The short title of a backlog item: derived from the text when none is given, backfilled by the migration, edited with a
//! length limit.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use headwork_core::backlog::{
    BacklogDraft, BacklogStatus, MAX_TITLE, check_title, derive_title, parse,
};
use headwork_core::{Actor, Config};
use headwork_store::{BacklogEdit, Store, StoreError, migrate};
use std::path::Path;

fn store() -> Store {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    store
}

fn draft(text: &str) -> BacklogDraft {
    let mut draft = parse(&format!("## me-sim\n\n- [ ] {text}\n"))
        .items
        .remove(0);
    draft.status = BacklogStatus::Backlog;
    draft
}

const LONG: &str = concat!(
    "Cars: SQLite run history \u{2014} runs, updates, validations, ",
    "validation_circuits, drivers, and everything else the trainer writes",
);

#[test]
fn derive_title_takes_the_first_clause_and_cuts_it_at_the_limit() {
    assert_eq!(derive_title("Fix the lock. Then retry"), "Fix the lock");
    assert_eq!(derive_title(LONG), "Cars: SQLite run history");
    assert_eq!(derive_title("Plain item (size S)"), "Plain item");
    let long = "word ".repeat(40);
    let title = derive_title(&long);
    assert_eq!(title.chars().count(), MAX_TITLE, "{title}");
    assert!(title.ends_with('\u{2026}'));
}

#[test]
fn check_title_refuses_empty_multiline_and_long_titles() {
    assert_eq!(check_title("  Short  ").unwrap(), "Short");
    assert!(check_title("   ").is_err());
    assert!(check_title("a\nb").is_err());
    assert!(check_title(&"x".repeat(MAX_TITLE + 1)).is_err());
    assert!(check_title(&"x".repeat(MAX_TITLE)).is_ok());
}

#[test]
fn a_new_item_gets_a_title_from_its_text_and_an_edit_sets_one() {
    let mut store = store();
    let item = store
        .add_backlog_item(&draft(LONG), Actor::Orchestrator)
        .unwrap();
    assert_eq!(item.title, "Cars: SQLite run history");
    let edit = BacklogEdit {
        title: Some("  Run history in SQLite ".to_owned()),
        ..BacklogEdit::default()
    };
    let edited = store
        .edit_backlog_item(item.id, &edit, Actor::Orchestrator)
        .unwrap();
    assert_eq!(edited.title, "Run history in SQLite");
    assert_eq!(edited.draft.text, LONG, "the text stays the description");
    let kept = store
        .edit_backlog_item(
            item.id,
            &BacklogEdit {
                append: Some("note".to_owned()),
                ..BacklogEdit::default()
            },
            Actor::Orchestrator,
        )
        .unwrap();
    assert_eq!(
        kept.title, "Run history in SQLite",
        "an edit without a title keeps it"
    );
}

#[test]
fn an_edit_with_a_title_over_the_limit_changes_nothing() {
    let mut store = store();
    let item = store
        .add_backlog_item(&draft("One"), Actor::Orchestrator)
        .unwrap();
    let edit = BacklogEdit {
        title: Some("x".repeat(MAX_TITLE + 1)),
        text: Some("Changed".to_owned()),
        ..BacklogEdit::default()
    };
    let refused = store.edit_backlog_item(item.id, &edit, Actor::Orchestrator);
    assert!(
        matches!(refused, Err(StoreError::InvalidBacklogItem(_))),
        "{refused:?}"
    );
    let now = store.backlog_item(item.id).unwrap();
    assert_eq!(
        (now.title.as_str(), now.draft.text.as_str()),
        ("One", "One")
    );
}

#[test]
fn the_migration_backfills_titles_the_way_derive_title_does() {
    let texts = [
        LONG,
        "Fix the lock. Then retry",
        "Plain item (size S)",
        "Short",
        "Trailing dot.",
        "Part one; part two",
    ];
    let long = "word ".repeat(40);
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    let before = headwork_store::MIGRATIONS
        .iter()
        .position(|sql| sql.contains("ADD COLUMN title"))
        .unwrap();
    for (number, sql) in headwork_store::MIGRATIONS.iter().take(before).enumerate() {
        conn.execute_batch(sql).unwrap();
        conn.pragma_update(None, "user_version", i64::try_from(number + 1).unwrap())
            .unwrap();
    }
    conn.execute_batch(
        "INSERT INTO projects (name, main_path, config_hash) VALUES ('demo', 'S:/demo', 'h');",
    )
    .unwrap();
    for (position, text) in texts.iter().copied().chain([long.as_str()]).enumerate() {
        conn.execute(
            "INSERT INTO backlog_items (project, text, status, owner, position, created_at, updated_at)
             VALUES ('demo', ?1, 'backlog', 'agent', ?2, 'now', 'now')",
            rusqlite::params![text, i64::try_from(position).unwrap() + 1],
        )
        .unwrap();
    }
    migrate(&mut conn).unwrap();
    let rows: Vec<(String, String)> = conn
        .prepare("SELECT text, title FROM backlog_items ORDER BY position")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows.len(), texts.len() + 1);
    for (text, title) in rows {
        assert_eq!(title, derive_title(&text), "title of `{text}`");
        assert!(title.chars().count() <= MAX_TITLE);
    }
}
