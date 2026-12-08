//! The demo data `headwork dev init` writes into a sandbox home.
//!
//! Two made-up projects with tasks in several lifecycle states, a lead with two parts, sessions, a pull request, an open
//! ask, a review with findings, a recap, backlog items with an epic, its children and a dependency, one blocked item, and
//! a few events.
//!
//! Everything goes through the store and backlog operations the real flows use, so every state is one the lifecycle
//! guards let through.

use anyhow::{Result, bail};
use headwork_core::backlog::{BlockReason, ItemKind};
use headwork_core::lifecycle::SessionFacts;
use headwork_core::review::{Instance, Level, NodeId, ReviewTrigger};
use headwork_core::{
    Actor, AskKind, CloseMode, MergeMode, NodeState, PermissionMode, ProjectName, RecapKind, Role,
    Severity, Slug, TaskRequest, TaskShape, Trigger,
};
use headwork_store::{
    ItemShape, NewAsk, NewFinding, NewPr, NewRecap, NewSession, NewTask, PrSeen, Store, Task,
    TaskId,
};

use super::Env;
use super::backlog::{self, AddRequest};

/// The first demo project.
pub const APP: &str = "demo-app";

/// The second demo project.
pub const DOCS: &str = "demo-docs";

/// What the seed wrote, for the report of `dev init`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Seeded {
    /// Tasks.
    pub tasks: usize,
    /// Backlog items, epics included.
    pub items: usize,
}

/// Writes the demo data into the store of a sandbox home.
///
/// # Errors
///
/// Fails when `env`'s home is not a sandbox home, a demo project is not configured, or the store refuses a step.
pub fn seed(store: &mut Store, env: &Env<'_>) -> Result<Seeded> {
    if !env.home.is_sandbox() {
        bail!(
            "the demo data goes only into a sandbox home; {} is not one",
            env.home.root().display()
        );
    }
    for project in [APP, DOCS] {
        if !env
            .config
            .projects
            .keys()
            .any(|name| name.as_str() == project)
        {
            bail!("the demo project `{project}` is not in the sandbox home's config");
        }
    }
    let tasks = seed_tasks(store, env)?;
    let items = seed_backlog(store, env)?;
    Ok(Seeded { tasks, items })
}

fn new_task(env: &Env<'_>, project: &str, slug: &str, shape: TaskShape<TaskId>) -> Result<NewTask> {
    Ok(NewTask {
        request: TaskRequest {
            project: ProjectName::new(project)?,
            slug: Slug::new(slug)?,
            kind: "task".to_owned(),
            model: None,
            effort: None,
            in_main: false,
            keep: false,
            close: CloseMode::Confirm,
            review: None,
            decision: None,
            merge: MergeMode::Ask,
        },
        brief_path: super::slashed(
            &env.home
                .root()
                .join("briefs")
                .join(format!("{project}-{slug}.md")),
        ),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape,
        holds: headwork_core::backlog::TaskHolds::default(),
    })
}

fn create(
    store: &mut Store,
    env: &Env<'_>,
    project: &str,
    slug: &str,
    shape: TaskShape<TaskId>,
) -> Result<Task> {
    let new = new_task(env, project, slug, shape)?;
    Ok(store.create_task(env.config, &new, Actor::Orchestrator)?)
}

fn session(store: &mut Store, id: &str, task: Option<TaskId>, role: Role) -> Result<()> {
    store.record_session(
        &NewSession {
            id: id.to_owned(),
            task_id: task,
            role,
            rc_name: id.to_owned(),
            host: "fake".to_owned(),
            host_workspace: None,
            host_surface: None,
        },
        Actor::User,
    )?;
    Ok(())
}

fn working(store: &mut Store, task: &Task, session_id: &str) -> Result<()> {
    store.start_task(task.id, Actor::Tick)?;
    session(store, session_id, Some(task.id), Role::Worker)?;
    store.transition(
        task.id,
        &Trigger::SessionStarted(SessionFacts {
            session_matches: true,
            launcher_alive: true,
        }),
        Actor::Hook,
    )?;
    Ok(())
}

fn seed_tasks(store: &mut Store, env: &Env<'_>) -> Result<usize> {
    session(store, "demo-orchestrator", None, Role::Orchestrator)?;
    let lead = create(store, env, APP, "search", TaskShape::Lead)?;
    working(store, &lead, "demo-lead")?;
    let index = create(
        store,
        env,
        APP,
        "search-index",
        TaskShape::Part { parent: lead.id },
    )?;
    working(store, &index, "demo-part-index")?;
    let ui = create(
        store,
        env,
        APP,
        "search-ui",
        TaskShape::Part { parent: lead.id },
    )?;
    store.append_event(
        Actor::Hook,
        Some(index.id),
        Some("demo-part-index"),
        "tool-used",
        &serde_json::json!({ "tool": "SendMessage", "to": "demo-lead", "summary": "the index builds" }),
    )?;

    let login = create(store, env, APP, "login-form", TaskShape::Plain)?;
    working(store, &login, "demo-login")?;
    store.transition(login.id, &Trigger::AskOpened, Actor::Hook)?;
    store.open_ask(
        &NewAsk {
            task_id: Some(login.id),
            session_id: Some("demo-login".to_owned()),
            kind: AskKind::Question,
            batched: false,
            question: "Should the login form remember the last user name?".to_owned(),
            options: vec![
                "Yes, remember it".to_owned(),
                "No, leave it empty".to_owned(),
            ],
            header: Some("Login form".to_owned()),
        },
        Actor::Hook,
    )?;

    let guide = create(store, env, DOCS, "getting-started", TaskShape::Plain)?;
    working(store, &guide, "demo-guide")?;
    let pr = NewPr {
        repo: "demo/demo-docs".to_owned(),
        number: 7,
        url: "https://github.com/demo/demo-docs/pull/7".to_owned(),
    };
    store.record_report(
        guide.id,
        "demo-guide",
        "review",
        "the getting started guide is ready for review",
        &[],
        Some(&pr),
    )?;
    store.transition(
        guide.id,
        &Trigger::ReviewOpened { repo_allowed: true },
        Actor::Hook,
    )?;
    store.record_pr(
        guide.id,
        &PrSeen {
            repo: "demo/demo-docs",
            number: 7,
            url: "https://github.com/demo/demo-docs/pull/7",
            state: "open",
        },
        Actor::Tick,
    )?;
    seed_review(store, guide.id, ui.id)?;
    store.add_recap(
        &NewRecap {
            task_id: Some(guide.id),
            session_id: Some("demo-guide"),
            kind: RecapKind::Session,
            body: "Wrote the getting started guide: install, first run, where the config lives. Waits for review.",
        },
        Actor::Worker,
    )?;

    let typo = create(store, env, DOCS, "fix-typos", TaskShape::Plain)?;
    store.append_event(
        Actor::User,
        Some(typo.id),
        None,
        "note",
        &serde_json::json!({ "text": "queued behind the guide" }),
    )?;
    let flaky = create(store, env, APP, "flaky-test", TaskShape::Plain)?;
    store.start_task(flaky.id, Actor::Tick)?;
    store.transition(flaky.id, &Trigger::LaunchFailed, Actor::Tick)?;
    Ok(7)
}

fn seed_review(store: &mut Store, task: TaskId, part: TaskId) -> Result<()> {
    let review = store.request_review(task, "code", Level::Standard, "", Actor::User)?;
    store.set_review_target(review.id, Some(part), "base", "head", Actor::Tick)?;
    store.move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)?;
    let Some(review) = store.review(review.id)? else {
        bail!("review {} vanished after its start", review.id);
    };
    let instance = Instance {
        node: NodeId::new("correctness")?,
        item: 0,
    };
    let findings = [
        NewFinding {
            file: Some("docs/getting-started.md"),
            line: Some(12),
            severity: Severity::Important,
            summary: "the install step names a command that does not exist",
            scenario: "a reader copies the command and it fails",
        },
        NewFinding {
            file: Some("docs/getting-started.md"),
            line: Some(40),
            severity: Severity::Nit,
            summary: "the config path is written with backslashes",
            scenario: "a reader on macOS looks for the wrong folder",
        },
    ];
    store.finish_review_node(
        &review,
        &instance,
        NodeState::Done,
        &findings,
        &[],
        Actor::Worker,
    )?;
    store.move_review(
        review.id,
        ReviewTrigger::Deliver,
        true,
        false,
        Actor::Worker,
    )?;
    Ok(())
}

fn add(
    store: &mut Store,
    env: &Env<'_>,
    project: &str,
    text: &str,
    shape: ItemShape,
) -> Result<i64> {
    let request = AddRequest {
        project: project.to_owned(),
        text: text.to_owned(),
        title: None,
        section: None,
        owner: None,
        not_before: None,
        due: None,
        notes: Vec::new(),
        shape,
    };
    let item = backlog::add_item_for(
        store,
        env,
        &request,
        backlog::backlog_actor(env.actor),
        None,
    )?;
    Ok(item.id)
}

fn seed_backlog(store: &mut Store, env: &Env<'_>) -> Result<usize> {
    let epic = add(
        store,
        env,
        APP,
        "Search across every page",
        ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    )?;
    let child = |parent: i64| ItemShape {
        parent: Some(parent),
        ..ItemShape::default()
    };
    let index = add(store, env, APP, "Build the search index", child(epic))?;
    add(
        store,
        env,
        APP,
        "Show search results as you type",
        child(epic),
    )?;
    let ranking = add(store, env, APP, "Rank results by recent use", child(epic))?;
    backlog::depend(store, env, ranking, &[index])?;
    add(store, env, DOCS, "Write the FAQ page", ItemShape::default())?;
    let blocked = add(
        store,
        env,
        DOCS,
        "Translate the guide",
        ItemShape::default(),
    )?;
    backlog::block(
        store,
        env,
        None,
        blocked,
        BlockReason::Event,
        Some("waits for the guide to be reviewed"),
    )?;
    add(
        store,
        env,
        APP,
        "For you: pick the colour of the new logo",
        ItemShape::default(),
    )?;
    Ok(7)
}
