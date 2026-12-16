//! The ops of a plan made at the desk or a console: the allowed-command check of the brief, the kind rules and the typed
//! turn (`ops::backlog::plan_at_desk`).

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::backlog::{self, AddRequest};
use headwork::ops::epic::PlanFields;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::{Actor, Config};
use headwork_store::{BacklogFilter, ItemPlan, ItemShape, Store};

const SESSION: &str = "desk-session";

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    _dir: common::TestDir,
}

fn forward(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn config_text(main: &Path) -> String {
    format!(
        "[machine]\nhost = \"wmux\"\n\n[project.demo]\nmain = \"{}\"\nworktree_new = \"builtin\"\nworktree_remove = \"builtin\"\n\
         worktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\
         user_only = [\"scripts/publish.sh\"]\nmain_only = [\"publish\"]\n\n[watch]\nexit_grace_s = 2\n",
        forward(main)
    )
}

fn world() -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    common::new_repo(&main);
    let text = config_text(&main);
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    std::fs::create_dir_all(home.root()).unwrap();
    std::fs::write(home.config_path(), &text).unwrap();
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

macro_rules! env_of {
    ($w:expr, $actor:expr) => {
        Env {
            home: &$w.home,
            config: &$w.config,
            host: &$w.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: $actor,
        }
    };
}

fn add_item(w: &mut World) -> i64 {
    let env = env_of!(w, Actor::User);
    backlog::add(
        &mut w.store,
        &env,
        &AddRequest {
            project: "demo".to_owned(),
            text: "Plan me at the desk".to_owned(),
            title: None,
            section: None,
            owner: None,
            not_before: None,
            due: None,
            notes: Vec::new(),
            shape: ItemShape {
                plan: ItemPlan::default(),
                ..ItemShape::default()
            },
        },
    )
    .unwrap();
    w.store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .last()
        .unwrap()
        .id
}

fn typed(w: &World) {
    w.store
        .append_event(
            Actor::Hook,
            None,
            Some(SESSION),
            "prompt",
            &serde_json::json!({ "cross_session": false, "notification": false }),
        )
        .unwrap();
}

fn fields(kind: &str, brief: &str) -> PlanFields {
    PlanFields {
        brief: Some(brief.to_owned()),
        kind: Some(kind.to_owned()),
        model: Some("sonnet".to_owned()),
        review: Some(1),
        ..PlanFields::default()
    }
}

fn plan(w: &mut World, id: i64, fields: &PlanFields) -> anyhow::Result<()> {
    let env = env_of!(w, Actor::Desk);
    backlog::plan_at_desk(&mut w.store, &env, id, SESSION, fields).map(drop)
}

fn untouched(w: &World, id: i64) {
    assert!(w.store.backlog_item(id).unwrap().go_at.is_none(), "no go");
    assert!(!w.store.analysis_logged(id).unwrap(), "no analysis");
    assert_eq!(w.store.backlog_plan(id).unwrap().brief, None, "no plan");
}

#[test]
fn a_typed_plan_for_a_listed_kind_stores_the_plan_and_the_go() {
    let mut w = world();
    let id = add_item(&mut w);
    typed(&w);
    plan(&mut w, id, &fields("code", "Goal: fix it.")).unwrap();
    let item = w.store.backlog_item(id).unwrap();
    assert!(item.go_at.is_some(), "the go is set");
    assert!(w.store.analysis_logged(id).unwrap(), "analysis logged");
    let stored = w.store.backlog_plan(id).unwrap();
    assert_eq!(stored.brief.as_deref(), Some("Goal: fix it."));
    assert_eq!(stored.task_kind.as_deref(), Some("code"));
    assert_eq!(stored.review, Some(1));
}

#[test]
fn a_brief_naming_a_user_only_command_is_refused_before_anything_is_written() {
    let mut w = world();
    let id = add_item(&mut w);
    typed(&w);
    let error = plan(
        &mut w,
        id,
        &fields(
            "code",
            "Goal: ship it.\n\nThen run `scripts/publish.sh --video wheel`.",
        ),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("scripts/publish.sh"), "{error}");
    untouched(&w, id);
    plan(
        &mut w,
        id,
        &fields("code", "Goal: ship it.\n\nNever run `scripts/publish.sh`."),
    )
    .unwrap();
}

#[test]
fn a_main_only_kind_and_an_unlisted_kind_stay_with_the_analyzer() {
    for (kind, expected) in [("publish", "main only"), ("docs", "start_now_kinds")] {
        let mut w = world();
        let id = add_item(&mut w);
        typed(&w);
        let error = plan(&mut w, id, &fields(kind, "Goal: do it."))
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{kind}: {error}");
        untouched(&w, id);
    }
}

#[test]
fn an_untyped_turn_plans_nothing() {
    let mut w = world();
    let id = add_item(&mut w);
    let error = plan(&mut w, id, &fields("code", "Goal: fix it."))
        .unwrap_err()
        .to_string();
    assert!(error.contains("typed"), "{error}");
    untouched(&w, id);
}

#[test]
fn a_plan_without_a_brief_is_refused() {
    let mut w = world();
    let id = add_item(&mut w);
    typed(&w);
    let error = plan(&mut w, id, &PlanFields::default())
        .unwrap_err()
        .to_string();
    assert!(error.contains("brief"), "{error}");
    untouched(&w, id);
}
