//! The feature check (`docs/feature-test.md`): a merged numbered headwork item gets its `For you` check at 30 days.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::backlog::{self, AddRequest};
use headwork::ops::feature_check::open_due;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::BacklogOwner;
use headwork_core::numbers::Day;
use headwork_core::{Actor, Config};
use headwork_store::{BacklogFilter, ItemShape, Store};

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    _dir: common::TestDir,
}

fn world() -> World {
    let dir = common::tempdir();
    let main = dir
        .path()
        .join("headwork")
        .display()
        .to_string()
        .replace('\\', "/");
    let text = format!(
        "[machine]\n\n[project.headwork]\nmain = \"{main}\"\nworktree_new = \"builtin\"\n\
         worktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\n\
         allowed_repos = [\"acme/headwork\"]\n"
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    World {
        _dir: dir,
        home,
        config,
        store,
        host: FakeHost::new(),
    }
}

impl World {
    fn add(&mut self, text: &str, notes: &[&str]) -> i64 {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::Tick,
        };
        let request = AddRequest {
            project: "headwork".to_owned(),
            text: text.to_owned(),
            title: None,
            section: None,
            owner: None,
            not_before: None,
            due: None,
            notes: notes.iter().map(|note| (*note).to_owned()).collect(),
            shape: ItemShape::default(),
        };
        backlog::add(&mut self.store, &env, &request).unwrap();
        self.store
            .backlog_items(&BacklogFilter::default())
            .unwrap()
            .last()
            .unwrap()
            .id
    }

    fn merged(&self, item: i64, at: &str) {
        let db = rusqlite::Connection::open(self.home.store_path()).unwrap();
        db.execute(
            "INSERT INTO tasks (id, project, slug, kind, state, model, brief_path, queued_at, updated_at)
             VALUES (?1, 'headwork', ?2, 'code', 'merged', 'sonnet', 'b.md', 'now', 'now')",
            rusqlite::params![item, format!("t{item}")],
        )
        .unwrap();
        db.execute(
            "INSERT INTO item_tasks (item_id, task_id, role, linked_at) VALUES (?1, ?1, 'worker', 'now')",
            rusqlite::params![item],
        )
        .unwrap();
        db.execute(
            "INSERT INTO events (at, actor, task_id, session_id, type, data)
             VALUES (?1, 'tick', ?2, '', 'transition', '{\"trigger\":\"merged\",\"to\":\"merged\"}')",
            rusqlite::params![at, item],
        )
        .unwrap();
    }

    fn open(&mut self, now_s: i64) -> Vec<i64> {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::Tick,
        };
        open_due(&mut self.store, &env, now_s).unwrap().checked
    }

    fn checks(&self) -> Vec<headwork_core::backlog::BacklogItem> {
        self.store
            .backlog_items(&BacklogFilter::default())
            .unwrap()
            .into_iter()
            .filter(|item| item.draft.text.starts_with("Feature check #"))
            .collect()
    }
}

const MERGED_S: i64 = 1_797_638_400;
const DAY: i64 = 86_400;

#[test]
fn a_merged_numbered_item_gets_its_for_you_check_at_30_days_and_only_once() {
    let mut w = world();
    let numbered = w.add("Faster close", &["Number: untouched_pct from 40% to 60%"]);
    let exempt = w.add("Fix a typo", &["Number: none (fix)"]);
    let bare = w.add("Old feature", &[]);
    for item in [numbered, exempt, bare] {
        w.merged(item, &Day::of_epoch(MERGED_S).instant());
    }
    assert!(
        w.open(MERGED_S + 30 * DAY - 1).is_empty(),
        "not yet at 30 days less a second"
    );
    assert_eq!(w.checks().len(), 0, "no check yet");
    assert_eq!(w.open(MERGED_S + 30 * DAY), vec![numbered], "at 30 days");
    let checks = w.checks();
    assert_eq!(checks.len(), 1, "{checks:?}");
    assert_eq!(checks[0].draft.text, format!("Feature check #{numbered}"));
    assert_eq!(checks[0].draft.owner, BacklogOwner::User, "for you");
    let notes = checks[0].draft.notes.join("\n");
    assert!(notes.contains("default is deletion"), "{notes}");
    assert!(notes.contains("untouched_pct from 40% to 60%"), "{notes}");
    assert!(w.open(MERGED_S + 31 * DAY).is_empty(), "opened once");
    assert_eq!(w.checks().len(), 1);
}

fn real_now_s() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

#[test]
fn the_check_gives_the_figure_in_the_week_of_the_merge_and_in_the_last_finished_week() {
    let mut w = world();
    let now = real_now_s();
    let last_week = Day::of_epoch(now).monday().plus(-6);
    let merged_s = (Day::of_epoch(now).plus(-45).monday().plus(2)).instant();
    let numbered = w.add("Faster close", &["Number: untouched_pct from 40% to 60%"]);
    let recent = w.add("Recent feature", &["Number: none (docs)"]);
    w.merged(numbered, &merged_s);
    w.merged(recent, &last_week.instant());
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute(
        "INSERT INTO events (at, actor, task_id, session_id, type, data)
         VALUES (?1, 'user', ?2, '', 'transition', '{\"trigger\":\"resume\",\"to\":\"spawning\"}')",
        rusqlite::params![Day::of_epoch(now).monday().plus(-7).instant(), recent],
    )
    .unwrap();
    drop(db);
    let at = w.store.epoch_of(&merged_s).unwrap().unwrap();
    assert_eq!(w.open(at + 30 * DAY), vec![numbered]);
    let notes = w.checks()[0].draft.notes.join("\n");
    assert!(
        notes.contains(
            "untouched_pct: then 100 (the week it merged), now 0 (the last finished week)"
        ),
        "{notes}"
    );
}

#[test]
fn only_merges_inside_the_sixty_day_window_are_found() {
    let mut w = world();
    let now = MERGED_S + 100 * DAY;
    let stale = w.add("Stale", &["Number: merged from 1 to 2"]);
    let late = w.add("Late", &["Number: merged from 1 to 2"]);
    w.merged(stale, &Day::of_epoch(now - 61 * DAY).instant());
    w.merged(late, &Day::of_epoch(now - 59 * DAY).instant());
    assert_eq!(
        w.open(now),
        vec![late],
        "59 days old is found after downtime, 61 is not"
    );
}

#[test]
fn a_check_that_cannot_be_opened_still_opens_the_next() {
    let mut w = world();
    let first = w.add("First thing", &["Number: untouched_pct from 40% to 60%"]);
    let second = w.add("Second thing", &["Number: untouched_pct from 40% to 60%"]);
    w.merged(first, &Day::of_epoch(MERGED_S).instant());
    w.merged(second, &Day::of_epoch(MERGED_S).instant());
    rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute(
            &format!(
                "CREATE TRIGGER refused BEFORE INSERT ON backlog_items WHEN NEW.text LIKE '%#{first}%' \
                 BEGIN SELECT RAISE(FAIL, 'refused'); END"
            ),
            [],
        )
        .unwrap();
    assert_eq!(w.open(MERGED_S + 30 * DAY), [second]);
}
