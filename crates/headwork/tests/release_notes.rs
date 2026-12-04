//! The release notes: grouping, the fallback to branch names, the breaking section and the pull requests no item owns.

use headwork::ops::release_notes::{
    AddedMigration, Facts, MergedPr, is_breaking, item_of_branch, render,
};
use headwork_store::DeliveredItem;

fn pr(number: i64, title: &str, branch: Option<&str>) -> MergedPr {
    MergedPr {
        number,
        title: title.to_owned(),
        branch: branch.map(str::to_owned),
        breaking: is_breaking(title, ""),
    }
}

fn delivered(pr: i64, id: i64, title: &str, epic: Option<&str>) -> DeliveredItem {
    DeliveredItem {
        pr,
        id,
        title: title.to_owned(),
        epic: epic.map(str::to_owned),
        section: None,
    }
}

#[test]
fn branch_names_give_item_ids() {
    let cases = [
        ("Ivan091/item-466-release-notes", Some(466)),
        ("item-7", Some(7)),
        ("item-x-1", None),
        ("store-restore-review-fixes", None),
    ];
    for (branch, expected) in cases {
        assert_eq!(item_of_branch(branch), expected, "branch {branch}");
    }
}

#[test]
fn breaking_titles() {
    let cases = [
        ("feat(config)!: rename a key", "", true),
        ("refactor: remove the dead keys", "", true),
        ("feat: a Go/Park/Drop pick", "", false),
        ("fix: x", "BREAKING CHANGE: y", true),
        ("fix: removal of nothing special", "", false),
    ];
    for (title, body, expected) in cases {
        assert_eq!(is_breaking(title, body), expected, "title {title}");
    }
}

#[test]
fn items_group_by_epic_and_the_rest_comes_last() {
    let facts = Facts {
        prs: vec![
            pr(1, "feat: a", Some("x/item-10-a")),
            pr(2, "feat: b", None),
            pr(3, "fix: c", Some("x/item-12-c")),
            pr(4, "chore: no item", None),
        ],
        items: vec![
            delivered(1, 10, "Do a", Some("Epic one")),
            delivered(2, 11, "Do b", None),
            delivered(1, 10, "Do a", Some("Epic one")),
        ],
        store_migrations: vec![AddedMigration {
            path: "crates/store/migrations/0047_x.sql".to_owned(),
            label: "0047 x".to_owned(),
        }],
        notes: Vec::new(),
    };
    let text = render(&facts);
    let expected = [
        "## Delivered

### Epic one

- #10 Do a (PR #1)

",
        "### Other items

- #11 Do b (PR #2)
- #12 fix: c (PR #3)

",
        "## Migrations

- store: 0047 x

",
        "## Pull requests without an item

- chore: no item (PR #4)
",
    ]
    .concat();
    assert_eq!(text, expected, "rendered notes");
}

#[test]
fn nothing_delivered_renders_nothing() {
    assert_eq!(render(&Facts::default()), "", "empty facts");
}
