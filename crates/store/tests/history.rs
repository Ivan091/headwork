//! The history of finished items in the store: filters, keyset paging, epics and their children.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use headwork_core::Actor;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogStatus, ItemKind, ItemStatus, Target,
};
use headwork_store::{BacklogMove, HistoryCursor, HistoryFilter, ItemShape, Store};

mod common;

struct Rig {
    store: Store,
    path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let dir = common::tempdir();
        let path = dir.path().join("state.db");
        Self {
            store: Store::open(&path).unwrap(),
            path,
            _dir: dir,
        }
    }

    fn set_done_on(&self, id: i64, on: Option<&str>) {
        rusqlite::Connection::open(&self.path)
            .unwrap()
            .execute(
                "UPDATE backlog_items SET done_on = ?1 WHERE id = ?2",
                rusqlite::params![on, id],
            )
            .unwrap();
    }
}

impl std::ops::Deref for Rig {
    type Target = Store;

    fn deref(&self) -> &Store {
        &self.store
    }
}

impl std::ops::DerefMut for Rig {
    fn deref_mut(&mut self) -> &mut Store {
        &mut self.store
    }
}

fn draft(project: &str, text: &str) -> BacklogDraft {
    let mut draft = BacklogDraft::from_line(project, text);
    draft.status = BacklogStatus::Backlog;
    draft
}

fn add(store: &mut Store, project: &str, text: &str, shape: &ItemShape) -> i64 {
    store
        .add_backlog_item_shaped(
            &draft(project, text),
            Actor::User,
            BacklogActor::User,
            None,
            shape,
        )
        .unwrap()
        .id
}

fn finish(store: &mut Store, id: i64, target: Target, note: &str) {
    store
        .move_backlog_item(
            id,
            &BacklogMove {
                reason: Some(note),
                ..BacklogMove::new(target, BacklogActor::User, Actor::User, true)
            },
        )
        .unwrap();
}

fn ids(store: &Store, filter: &HistoryFilter) -> Vec<i64> {
    store
        .backlog_history(filter)
        .unwrap()
        .items
        .iter()
        .map(|row| row.item.id)
        .collect()
}

fn sample() -> (Store, [i64; 5]) {
    let mut store = Store::open_in_memory().unwrap();
    let plain = ItemShape::default();
    let a = add(&mut store, "alpha", "ship the parser", &plain);
    let b = add(&mut store, "alpha", "drop the lexer", &plain);
    let c = add(&mut store, "beta", "tune the brakes", &plain);
    let open = add(&mut store, "beta", "still open", &plain);
    let d = add(&mut store, "alpha", "second parser pass", &plain);
    finish(
        &mut store,
        a,
        Target::Done,
        "merged https://github.com/o/r/pull/7",
    );
    finish(&mut store, b, Target::Cancelled, "not needed");
    finish(&mut store, c, Target::Done, "merged");
    finish(&mut store, d, Target::Done, "merged");
    (store, [a, b, c, open, d])
}

#[test]
fn only_done_and_cancelled_items_are_listed_newest_id_first_on_one_day() {
    let (store, [a, b, c, open, d]) = sample();
    let page = store.backlog_history(&HistoryFilter::default()).unwrap();
    assert_eq!(page.total, 4, "the open item is not history");
    assert_eq!(page.next, None, "one page");
    let listed: Vec<i64> = page.items.iter().map(|row| row.item.id).collect();
    assert_eq!(listed, vec![d, c, b, a], "same day: the larger id first");
    assert!(!listed.contains(&open));
    assert_eq!(
        page.items[0].finished,
        store.backlog_today().unwrap().to_string()
    );
}

#[test]
fn filters_narrow_by_project_outcome_text_and_dates() {
    let (store, [a, b, c, _, d]) = sample();
    let by = |change: &dyn Fn(&mut HistoryFilter)| {
        let mut filter = HistoryFilter::default();
        change(&mut filter);
        ids(&store, &filter)
    };
    assert_eq!(by(&|f| f.project = Some("beta".to_owned())), vec![c]);
    assert_eq!(by(&|f| f.outcome = Some(ItemStatus::Cancelled)), vec![b]);
    assert_eq!(by(&|f| f.outcome = Some(ItemStatus::Done)), vec![d, c, a]);
    assert_eq!(
        by(&|f| f.text = Some("PARSER".to_owned())),
        vec![d, a],
        "any case"
    );
    assert_eq!(by(&|f| f.text = Some("#2".to_owned())), vec![b], "by id");
    assert_eq!(
        by(&|f| f.text = Some("not needed".to_owned())),
        vec![b],
        "by note"
    );
    assert_eq!(
        by(&|f| f.text = Some("100%".to_owned())),
        Vec::<i64>::new(),
        "no wildcards"
    );
    let today = store.backlog_today().unwrap().to_string();
    assert_eq!(by(&|f| f.from = Some(today.clone())).len(), 4);
    assert_eq!(by(&|f| f.to = Some(today.clone())).len(), 4);
    assert_eq!(by(&|f| f.from = Some("2999-01-01".to_owned())).len(), 0);
    assert_eq!(by(&|f| f.to = Some("2000-01-01".to_owned())).len(), 0);
    assert_eq!(by(&|f| f.within_days = Some(1)).len(), 4, "today counts");
}

#[test]
fn keyset_pages_walk_the_list_without_gaps_or_repeats() {
    let (store, _) = sample();
    let mut seen = Vec::new();
    let mut after = None;
    let mut pages = 0;
    loop {
        let page = store
            .backlog_history(&HistoryFilter {
                limit: 3,
                after: after.clone(),
                ..HistoryFilter::default()
            })
            .unwrap();
        assert_eq!(page.total, 4, "the total ignores the page");
        seen.extend(page.items.iter().map(|row| row.item.id));
        pages += 1;
        match page.next {
            Some(cursor) => after = Some(HistoryCursor::parse(&cursor).unwrap()),
            None => break,
        }
    }
    assert_eq!(pages, 2);
    assert_eq!(seen.len(), 4);
    let mut sorted = seen.clone();
    sorted.sort_unstable_by(|a, b| b.cmp(a));
    assert_eq!(seen, sorted, "newest first, no repeats");
}

#[test]
fn a_finished_epic_expands_to_its_children_and_hides_them_from_the_list() {
    let mut store = Store::open_in_memory().unwrap();
    let epic = add(
        &mut store,
        "alpha",
        "big plan",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let child = |store: &mut Store, text: &str| {
        add(
            store,
            "alpha",
            text,
            &ItemShape {
                parent: Some(epic),
                ..ItemShape::default()
            },
        )
    };
    let one = child(&mut store, "first step");
    let two = child(&mut store, "second step");
    finish(&mut store, one, Target::Done, "merged");
    assert_eq!(
        ids(&store, &HistoryFilter::default()),
        vec![one],
        "a child of an open epic is listed"
    );
    finish(&mut store, two, Target::Cancelled, "dropped");
    finish(&mut store, epic, Target::Done, "all done");
    let page = store.backlog_history(&HistoryFilter::default()).unwrap();
    let listed: Vec<i64> = page.items.iter().map(|row| row.item.id).collect();
    assert_eq!(listed, vec![epic], "the children sit under their epic");
    assert_eq!(page.items[0].children, 2);
    assert_eq!(
        ids(
            &store,
            &HistoryFilter {
                epic: Some(epic),
                ..HistoryFilter::default()
            }
        ),
        vec![two, one],
        "the epic filter lists the children with their own outcomes"
    );
}

#[test]
fn cursors_parse_only_their_own_text() {
    let cursor = HistoryCursor {
        finished: "2026-11-29".to_owned(),
        id: 42,
    };
    assert_eq!(HistoryCursor::parse(&cursor.encode()), Some(cursor));
    for bad in [
        "",
        "42",
        "2026-11-29",
        "2026-11-29:x",
        "yesterday:4",
        "2026/11/29:4",
    ] {
        assert_eq!(HistoryCursor::parse(bad), None, "{bad}");
    }
}

fn added(rig: &mut Rig, project: &str, text: &str, target: Target, on: &str) -> i64 {
    let id = add(rig, project, text, &ItemShape::default());
    finish(rig, id, target, "finished");
    rig.set_done_on(id, Some(on));
    id
}

fn dated() -> (Rig, [i64; 4]) {
    let mut store = Rig::new();
    let old = added(&mut store, "alpha", "old done", Target::Done, "2026-01-05");
    let mid = added(
        &mut store,
        "alpha",
        "mid cancelled",
        Target::Cancelled,
        "2026-01-10",
    );
    let last = added(&mut store, "beta", "last done", Target::Done, "2026-01-10");
    let big = added(
        &mut store,
        "alpha",
        "oldest but newest id",
        Target::Done,
        "2026-01-01",
    );
    (store, [old, mid, last, big])
}

#[test]
fn the_order_and_the_cursor_follow_the_date_before_the_id() {
    let (store, [old, mid, last, big]) = dated();
    assert_eq!(
        ids(&store, &HistoryFilter::default()),
        vec![last, mid, old, big]
    );
    let page = store
        .backlog_history(&HistoryFilter {
            limit: 2,
            ..HistoryFilter::default()
        })
        .unwrap();
    let cursor = HistoryCursor::parse(&page.next.unwrap()).unwrap();
    assert_eq!(cursor.finished, "2026-01-10");
    let rest = ids(
        &store,
        &HistoryFilter {
            limit: 2,
            after: Some(cursor),
            ..HistoryFilter::default()
        },
    );
    assert_eq!(
        rest,
        vec![old, big],
        "the larger id on an older date comes last"
    );
}

#[test]
fn date_bounds_are_inclusive_and_a_cancelled_item_keeps_its_cancel_date_after_an_edit() {
    let (mut store, [old, mid, last, big]) = dated();
    let by = |store: &Store, from: Option<&str>, to: Option<&str>| {
        ids(
            store,
            &HistoryFilter {
                from: from.map(str::to_owned),
                to: to.map(str::to_owned),
                ..HistoryFilter::default()
            },
        )
    };
    assert_eq!(
        by(&store, Some("2026-01-05"), Some("2026-01-10")),
        vec![last, mid, old]
    );
    assert_eq!(by(&store, Some("2026-01-06"), None), vec![last, mid]);
    assert_eq!(by(&store, None, Some("2026-01-04")), vec![big]);
    store
        .edit_backlog_item(
            mid,
            &headwork_store::BacklogEdit {
                append: Some("a later note".to_owned()),
                ..headwork_store::BacklogEdit::default()
            },
            Actor::User,
        )
        .unwrap();
    assert_eq!(
        by(&store, Some("2026-01-10"), Some("2026-01-10")),
        vec![last, mid],
        "an edit after the cancel does not move it"
    );
}

#[test]
fn a_child_stays_listed_when_the_filters_leave_its_finished_epic_out() {
    let mut store = Store::open_in_memory().unwrap();
    let epic = add(
        &mut store,
        "alpha",
        "big plan",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let child = add(
        &mut store,
        "alpha",
        "its step",
        &ItemShape {
            parent: Some(epic),
            ..ItemShape::default()
        },
    );
    finish(&mut store, child, Target::Cancelled, "dropped");
    finish(&mut store, epic, Target::Done, "all done");
    let by = |outcome: Option<ItemStatus>, project: Option<&str>| {
        ids(
            &store,
            &HistoryFilter {
                outcome,
                project: project.map(str::to_owned),
                ..HistoryFilter::default()
            },
        )
    };
    assert_eq!(by(None, None), vec![epic], "nested under the epic");
    assert_eq!(
        by(Some(ItemStatus::Cancelled), None),
        vec![child],
        "the epic is filtered out"
    );
    assert_eq!(
        ids(
            &store,
            &HistoryFilter {
                text: Some("step".to_owned()),
                ..HistoryFilter::default()
            }
        ),
        vec![child],
        "a text search lists it flat"
    );
}

fn days_from_civil(text: &str) -> i64 {
    let mut parts = text.split('-').map(|part| part.parse::<i64>().unwrap());
    let (y, m, d) = (
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap(),
    );
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[test]
fn within_days_counts_today_as_the_first_day_and_a_done_item_without_a_date_finishes_today() {
    let mut store = Rig::new();
    let today = store.backlog_today().unwrap().to_string();
    let base = days_from_civil(&today);
    let on = |back: i64| civil_from_days(base - back);
    let today_item = added(&mut store, "alpha", "today", Target::Done, &on(0));
    let yesterday = added(&mut store, "alpha", "yesterday", Target::Done, &on(1));
    let before = added(&mut store, "alpha", "two days ago", Target::Done, &on(2));
    let by = |days: u32| {
        ids(
            &store,
            &HistoryFilter {
                within_days: Some(days),
                ..HistoryFilter::default()
            },
        )
    };
    assert_eq!(by(1), vec![today_item]);
    assert_eq!(
        by(2),
        vec![today_item, yesterday],
        "two days: today and yesterday"
    );
    assert_eq!(by(3), vec![today_item, yesterday, before]);

    let undated = add(&mut store, "alpha", "undated", &ItemShape::default());
    finish(&mut store, undated, Target::Done, "finished");
    store.set_done_on(undated, None);
    let page = store
        .backlog_history(&HistoryFilter {
            text: Some("undated".to_owned()),
            ..HistoryFilter::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(
        page.items[0].finished, today,
        "updated_at stands in for a missing done_on"
    );
}

#[test]
fn an_epic_finished_with_an_open_child_counts_only_the_finished_child() {
    let mut store = Store::open_in_memory().unwrap();
    let epic = add(
        &mut store,
        "alpha",
        "big plan",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let child = |store: &mut Store, text: &str| {
        add(
            store,
            "alpha",
            text,
            &ItemShape {
                parent: Some(epic),
                ..ItemShape::default()
            },
        )
    };
    child(&mut store, "still open");
    let done = child(&mut store, "finished step");
    finish(&mut store, done, Target::Done, "merged");
    finish(&mut store, epic, Target::Done, "closed with a child left");
    let page = store.backlog_history(&HistoryFilter::default()).unwrap();
    let listed: Vec<i64> = page.items.iter().map(|row| row.item.id).collect();
    assert_eq!(
        listed,
        vec![epic],
        "the finished child sits under its finished epic"
    );
    assert_eq!(
        page.items[0].children, 1,
        "only the finished child is counted"
    );
}

#[test]
fn a_flat_history_lists_the_children_of_a_finished_epic() {
    let mut store = Store::open_in_memory().unwrap();
    let epic = add(
        &mut store,
        "alpha",
        "big thing",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let child = add(
        &mut store,
        "alpha",
        "first step",
        &ItemShape {
            parent: Some(epic),
            ..ItemShape::default()
        },
    );
    finish(&mut store, child, Target::Done, "merged");
    finish(&mut store, epic, Target::Done, "all done");
    assert_eq!(ids(&store, &HistoryFilter::default()), vec![epic]);
    let flat = HistoryFilter {
        flat: true,
        ..HistoryFilter::default()
    };
    assert_eq!(ids(&store, &flat), vec![child, epic]);
}
