//! `backlog refine`: the detector on a store, and `--apply` changing only the kinds the item's own words decide.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::backlog::{self, AddRequest};
use headwork::ops::refine;
use headwork_adapters::git::FakeGit;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{
    BacklogStatus, BlockReason, ItemStatus, RefineChange, RefineFinding, RefineKind,
};
use headwork_core::{Actor, Config, TaskShape};
use headwork_store::{
    BacklogFilter, EVENT_BACKLOG_REFINED, EVENT_REFINE_RAN, EVENT_REFINE_REVIEWED, EventFilter,
    ItemShape, NewTask, PrSeen, Store,
};

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    _dir: tempfile::TempDir,
}

fn world() -> World {
    let dir = common::tempdir();
    let main = dir
        .path()
        .join("demo")
        .display()
        .to_string()
        .replace('\\', "/");
    let text = format!(
        "[machine]\nhost = \"wmux\"\n\n[project.demo]\nmain = \"{main}\"\nworktree_new = \"builtin\"\n\
         worktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\n\
         allowed_repos = [\"acme/demo\"]\n\n[digest]\npush_hour = 0\n"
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

macro_rules! env {
    ($w:expr) => {
        Env {
            home: &$w.home,
            config: &$w.config,
            host: &$w.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::Tick,
        }
    };
}

fn add(w: &mut World, text: &str) -> i64 {
    let env = env!(w);
    let request = AddRequest {
        project: "demo".to_owned(),
        text: text.to_owned(),
        title: None,
        section: None,
        owner: None,
        not_before: None,
        due: None,
        notes: Vec::new(),
        shape: ItemShape::default(),
    };
    backlog::add(&mut w.store, &env, &request).unwrap();
    w.store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .last()
        .unwrap()
        .id
}

fn count(store: &Store, kind: &str) -> usize {
    store
        .events(EventFilter {
            task: None,
            limit: 1000,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == kind)
        .count()
}

#[test]
fn apply_changes_only_the_safe_kinds_and_a_second_run_changes_nothing() {
    let mut w = world();
    let dated = add(&mut w, "re-check GPU resets around 2099-11-30");
    let waiting = add(&mut w, "W3 directions: needs the user's goal and budget");
    let ended = add(&mut w, "a review stuck in asking");
    let first = add(&mut w, "settle disputes; this also ends #3");
    let interim = add(&mut w, "make the fallback run here. Interim until #4 lands");
    let user = Env {
        actor: Actor::User,
        ..env!(w)
    };
    backlog::finish(&mut w.store, &user, first, Some("merged")).unwrap();
    let env = env!(w);
    let git = FakeGit::new();

    let report = refine::run(&mut w.store, &env, &git, false).unwrap();
    let kinds: Vec<(i64, RefineKind)> = report
        .findings
        .iter()
        .map(|finding| (finding.item, finding.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            (dated, RefineKind::DateInText),
            (waiting, RefineKind::WaitsInText),
            (ended, RefineKind::DeliveredUnlinked),
            (interim, RefineKind::SupersededByText),
        ]
    );
    assert!(report.applied.is_empty(), "a plain run changes nothing");
    assert_eq!(count(&w.store, EVENT_REFINE_RAN), 0);

    let report = refine::run(&mut w.store, &env, &git, true).unwrap();
    assert_eq!(report.applied.len(), 2, "{report:?}");
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let dated = w.store.backlog_item(dated).unwrap();
    assert_eq!(
        dated.draft.not_before.as_ref().map(ToString::to_string),
        Some("2099-11-30".to_owned())
    );
    let waiting = w.store.backlog_item(waiting).unwrap();
    assert!(matches!(
        &waiting.draft.status,
        BacklogStatus::Blocked(block) if block.reason == BlockReason::Decision
    ));
    for id in [ended, interim] {
        assert_eq!(
            w.store.backlog_item(id).unwrap().draft.status.kind(),
            ItemStatus::Backlog,
            "a proposal is never applied alone"
        );
    }
    assert_eq!(count(&w.store, EVENT_BACKLOG_REFINED), 2);
    assert_eq!(w.store.digest_refined().unwrap().len(), 2);

    let again = refine::run(&mut w.store, &env, &git, true).unwrap();
    assert!(again.applied.is_empty(), "{again:?}");
    assert_eq!(count(&w.store, EVENT_BACKLOG_REFINED), 2);
}

macro_rules! user_env {
    ($w:expr) => {
        Env {
            actor: Actor::User,
            ..env!($w)
        }
    };
}

#[test]
fn a_manual_apply_by_the_user_blocks_too_and_does_not_count_as_the_days_run() {
    let mut w = world();
    let waiting = add(&mut w, "needs the user's goal and budget");
    let env = user_env!(w);
    let report = refine::run(&mut w.store, &env, &FakeGit::new(), true).unwrap();
    assert_eq!(report.applied.len(), 1, "{report:?}");
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(
        w.store.backlog_item(waiting).unwrap().draft.status.kind(),
        ItemStatus::Blocked
    );
    assert!(w.store.refine_due(0).unwrap(), "only the tick's run counts");
}

#[test]
fn a_change_the_user_undid_is_not_made_again() {
    let mut w = world();
    let waiting = add(&mut w, "needs the user's goal and budget");
    let env = env!(w);
    let git = FakeGit::new();
    refine::run(&mut w.store, &env, &git, true).unwrap();
    backlog::unblock(&mut w.store, &user_env!(w), waiting).unwrap();
    let again = refine::run(&mut w.store, &env, &git, true).unwrap();
    assert!(again.applied.is_empty(), "{again:?}");
    assert_eq!(
        w.store.backlog_item(waiting).unwrap().draft.status.kind(),
        ItemStatus::Backlog
    );
}

#[test]
fn a_safe_change_the_store_refuses_is_listed_and_the_others_go_on() {
    let mut w = world();
    let finished = add(&mut w, "already done");
    let dated = add(&mut w, "re-check around 2099-11-30");
    backlog::finish(&mut w.store, &user_env!(w), finished, Some("ok")).unwrap();
    let env = env!(w);
    let bad = RefineFinding {
        kind: RefineKind::WaitsInText,
        item: finished,
        evidence: "x".to_owned(),
        change: RefineChange::Block {
            reason: BlockReason::Event,
            note: "x".to_owned(),
        },
        safe: true,
    };
    let mut all = vec![bad];
    all.extend(refine::detect(&w.store, &env, None).unwrap().0);
    let (applied, failed) = refine::apply_findings(&mut w.store, &env, &all).unwrap();
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].item, dated);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(failed[0].starts_with(&format!("#{finished}")));
}

#[test]
fn the_daily_run_follows_the_flag_and_runs_once() {
    let mut w = world();
    add(&mut w, "needs the user's goal and budget");
    let env = env!(w);
    let mut off = w.config.clone();
    off.backlog.refine = false;
    let silent = Env {
        config: &off,
        ..env!(w)
    };
    assert!(refine::daily(&mut w.store, &silent).unwrap().is_none());
    let first = refine::daily(&mut w.store, &env).unwrap();
    assert_eq!(first.map(|report| report.applied.len()), Some(1));
    assert_eq!(count(&w.store, EVENT_REFINE_RAN), 1);
    assert!(
        refine::daily(&mut w.store, &env).unwrap().is_none(),
        "once a day"
    );
}

#[test]
fn a_merged_pull_request_that_names_an_item_is_found_and_an_unreadable_one_is_counted() {
    let mut w = world();
    let named = add(&mut w, "rustdoc in the quick check");
    let task = w
        .store
        .create_task(
            &w.config,
            &NewTask {
                request: headwork_core::TaskRequest {
                    project: headwork_core::ProjectName::new("demo").unwrap(),
                    slug: headwork_core::Slug::new("docs").unwrap(),
                    kind: "task".to_owned(),
                    model: Some(headwork_core::Model::Sonnet),
                    effort: None,
                    in_main: false,
                    keep: false,
                    close: headwork_core::CloseMode::Silent,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Ask,
                },
                brief_path: "briefs/demo-docs.md".to_owned(),
                depends_on: None,
                permission_mode: headwork_core::PermissionMode::Auto,
                shape: TaskShape::Plain,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            Actor::User,
        )
        .unwrap();
    let url = "https://github.com/acme/demo/pull/7";
    w.store
        .record_pr(
            task.id,
            &PrSeen {
                repo: "acme/demo",
                number: 7,
                url,
                state: "merged",
            },
            Actor::Tick,
        )
        .unwrap();
    let env = env!(w);
    let git = FakeGit::new();
    git.set_text(url, "feat: docs\n\n(backlog #9999, #1)");
    let (found, unread) = refine::detect(&w.store, &env, Some(&git)).unwrap();
    assert_eq!(unread, 0);
    assert_eq!(
        found
            .iter()
            .map(|finding| (finding.item, finding.kind))
            .collect::<Vec<_>>(),
        [(named, RefineKind::DeliveredUnlinked)]
    );
    git.set_texts_down(true);
    let (found, unread) = refine::detect(&w.store, &env, Some(&git)).unwrap();
    assert_eq!((found.len(), unread), (0, 1));
    let report = refine::run(&mut w.store, &env, &git, false).unwrap();
    assert!(report.text().contains("partial"), "{}", report.text());
}

#[test]
fn digest_says_refine_is_due_until_a_refinement_is_logged_for_seven_days() {
    let mut w = world();
    add(&mut w, "an open item");
    let env = env!(w);
    let due = |w: &World| {
        headwork::ops::digest::digest(&w.store, &w.config)
            .unwrap()
            .render()
    };
    assert!(due(&w).contains("backlog refine due"), "{}", due(&w));
    refine::run(&mut w.store, &env, &FakeGit::new(), true).unwrap();
    assert!(due(&w).contains("backlog refine due"), "{}", due(&w));
    refine::run(&mut w.store, &env, &FakeGit::new(), false).unwrap();
    assert!(!due(&w).contains("backlog refine due"), "{}", due(&w));
    rusqlite::Connection::open(w.home.root().join("state.db"))
        .unwrap()
        .execute(
            "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-8 days') WHERE type = ?1",
            [EVENT_REFINE_REVIEWED],
        )
        .unwrap();
    assert!(due(&w).contains("backlog refine due"), "{}", due(&w));
}
