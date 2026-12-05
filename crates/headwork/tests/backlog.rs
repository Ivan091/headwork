//! The backlog list: the CLI against a temporary `HEADWORK_HOME` and a temporary copy of the fixture, the export rules, and
//! a task spawned for an item against the fake host.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::backlog::{self, AddRequest, Export};
use headwork::ops::close::close;
use headwork::ops::spawn::SpawnRequest;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{BacklogStatus, MoveVia};
use headwork_core::{
    Actor, Config, Model, PermissionMode, ProjectName, Role, Slug, TaskRequest, TaskState,
};
use headwork_store::{BacklogFilter, EventFilter, ItemShape, NewSession, Store};

fn fixture() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/backlog.md");
    std::fs::read_to_string(path).unwrap()
}

fn forward(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

struct Machine {
    dir: tempfile::TempDir,
}

impl Machine {
    fn new(with_file: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let file = forward(&dir.path().join("backlog.md"));
        let item = if with_file {
            format!("\n[backlog]\nfile = \"{file}\"\n")
        } else {
            String::new()
        };
        std::fs::write(
            home.join("config.toml"),
            format!("[machine]\nhost = \"wmux\"\n{item}"),
        )
        .unwrap();
        Self { dir }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("backlog.md")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in(self.dir.path(), args)
    }

    fn run_in(&self, cwd: &Path, args: &[&str]) -> Output {
        self.run_as(cwd, None, args)
    }

    fn run_in_session(&self, role: Option<&str>, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
        command
            .current_dir(self.dir.path())
            .args(args)
            .env("HEADWORK_HOME", self.home())
            .env("HEADWORK_CLAUDE_JSON", self.dir.path().join(".claude.json"))
            .env("HEADWORK_CLAUDE_DIR", self.dir.path().join(".claude"))
            .env("HEADWORK_SESSION", "some-session")
            .env_remove("HEADWORK_ROLE");
        if let Some(role) = role {
            command.env("HEADWORK_ROLE", role);
        }
        command.output().unwrap()
    }

    fn run_as(&self, cwd: &Path, role: Option<&str>, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
        command
            .current_dir(cwd)
            .args(args)
            .env("HEADWORK_HOME", self.home())
            .env("HEADWORK_CLAUDE_JSON", self.dir.path().join(".claude.json"))
            .env("HEADWORK_CLAUDE_DIR", self.dir.path().join(".claude"))
            .env_remove("HEADWORK_ROLE")
            .env_remove("HEADWORK_SESSION");
        if let Some(role) = role {
            command.env("HEADWORK_ROLE", role);
            let id = format!("session-{role}");
            let known = match role {
                "worker" => Some(Role::Worker),
                "orchestrator" => Some(Role::Orchestrator),
                _ => None,
            };
            if let Some(known) = known {
                self.record_session(&id, known);
            }
            command.env("HEADWORK_SESSION", id);
        }
        command.output().unwrap()
    }

    fn record_session(&self, id: &str, role: Role) {
        let mut store = Store::open(&self.home().join("state.db")).unwrap();
        if store.hook_session(id).unwrap().is_some() {
            return;
        }
        store
            .record_session(
                &NewSession {
                    id: id.to_owned(),
                    task_id: None,
                    role,
                    rc_name: id.to_owned(),
                    host: "fake".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::User,
            )
            .unwrap();
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn backups(&self) -> usize {
        std::fs::read_dir(self.home().join("backlog-backups")).map_or(0, Iterator::count)
    }
}

#[test]
fn the_fixture_imports_idempotently_and_the_dry_run_writes_nothing() {
    let m = Machine::new(true);
    std::fs::write(m.file(), fixture()).unwrap();
    let dry = m.ok(&["backlog", "import", "--dry-run"]);
    assert!(
        dry.contains(
            "18 added, 0 already in the store, 1 duplicate in the file, 3 lines not parsed"
        ),
        "{dry}"
    );
    assert!(
        dry.contains("line 18: stray words that belong to nothing"),
        "{dry}"
    );
    assert!(
        m.ok(&["backlog", "list", "--status", "all"])
            .contains("no matching")
    );
    let real = m.ok(&["backlog", "import"]);
    assert!(real.starts_with("imported "), "{real}");
    let again = m.ok(&["backlog", "import"]);
    assert!(
        again.contains("0 added, 18 already in the store, 1 duplicate in the file"),
        "{again}"
    );
    assert_eq!(
        m.ok(&["backlog", "list", "--status", "all", "--json"])
            .matches("\"project\"")
            .count(),
        18
    );
    assert_eq!(
        std::fs::read_to_string(m.file()).unwrap(),
        fixture(),
        "an import never rewrites the file"
    );
}

#[test]
fn export_refuses_a_file_that_was_never_imported_then_keeps_a_copy_of_the_original() {
    let m = Machine::new(true);
    std::fs::write(m.file(), fixture()).unwrap();
    let refused = m.run(&["backlog", "export"]);
    assert!(!refused.status.success(), "refused");
    assert!(
        String::from_utf8_lossy(&refused.stdout).contains("run `headwork backlog import` first"),
        "{}",
        String::from_utf8_lossy(&refused.stdout)
    );
    assert_eq!(std::fs::read_to_string(m.file()).unwrap(), fixture());
    m.ok(&["backlog", "import"]);
    let first = m.ok(&["backlog", "export"]);
    assert!(first.contains("a copy is in"), "{first}");
    assert_eq!(m.backups(), 1);
    let written = std::fs::read_to_string(m.file()).unwrap();
    assert!(
        written.starts_with("# Backlog\n\nGenerated by headwork"),
        "{written}"
    );
    assert!(written.contains("## Done (last 20)"), "{written}");
    assert!(
        !written.contains("Food connector"),
        "dropped items are not exported"
    );
    let same = m.ok(&["backlog", "export"]);
    assert!(same.contains("up to date"), "{same}");
    assert_eq!(m.backups(), 1, "an unchanged export copies nothing");
}

#[test]
fn a_change_exports_and_a_hand_edit_is_backed_up_before_it_is_overwritten() {
    let m = Machine::new(true);
    std::fs::write(m.file(), fixture()).unwrap();
    m.ok(&["backlog", "import"]);
    m.ok(&["backlog", "export"]);
    let added = m.ok(&[
        "backlog",
        "add",
        "headwork",
        "For you: look at the digest",
        "--due",
        "2026-12-24",
        "--note",
        "first note",
    ]);
    assert!(
        added.contains("[headwork] look at the digest (user"),
        "{added}"
    );
    assert!(added.contains("exported to"), "{added}");
    assert_eq!(
        m.backups(),
        1,
        "the export that followed the import's original"
    );
    let text = std::fs::read_to_string(m.file()).unwrap();
    assert!(
        text.contains("## headwork\n\n- [ ] For you: look at the digest (due 2026-12-24) (added "),
        "{text}"
    );
    assert!(text.contains("\n  - first note\n"), "{text}");
    std::fs::write(m.file(), format!("{text}\n- [ ] edited by hand\n")).unwrap();
    let id = added
        .split_whitespace()
        .next()
        .unwrap()
        .trim_start_matches('#')
        .to_owned();
    let done = m.ok(&["backlog", "done", &id, "--note", "looked"]);
    assert!(done.contains("a copy is in"), "{done}");
    assert_eq!(m.backups(), 2);
    let after = std::fs::read_to_string(m.file()).unwrap();
    assert!(!after.contains("edited by hand"), "overwritten");
    assert!(after.contains("(done 20"), "{after}");
    let log = m.ok(&["log", "--limit", "200"]);
    assert!(log.contains("backlog-export-overwrote"), "{log}");
    let edited = m.ok(&["backlog", "edit", &id, "--due", "none", "--text", "renamed"]);
    assert!(edited.contains("renamed"), "{edited}");
    let reopened = m.ok(&["backlog", "reopen", &id]);
    assert!(reopened.contains("renamed (user"), "{reopened}");
}

#[test]
fn without_a_file_every_change_works_and_says_nothing_is_exported() {
    let m = Machine::new(false);
    let added = m.ok(&["backlog", "add", "me-sim", "Plain item"]);
    assert!(added.contains("no backlog file is set"), "{added}");
    let list = m.ok(&["backlog"]);
    assert!(
        list.contains("[me-sim] Plain item (agent, added "),
        "{list}"
    );
    let failed = m.run(&["backlog", "import"]);
    assert!(!failed.status.success(), "import needs a file");
}

fn id_of(line: &str) -> String {
    line.split_whitespace()
        .next()
        .unwrap()
        .trim_start_matches('#')
        .to_owned()
}

#[test]
fn a_deleted_file_is_written_again_and_a_hand_edit_stays_while_the_store_is_unchanged() {
    let m = Machine::new(true);
    std::fs::write(m.file(), fixture()).unwrap();
    m.ok(&["backlog", "import"]);
    m.ok(&["backlog", "export"]);
    std::fs::remove_file(m.file()).unwrap();
    let again = m.ok(&["backlog", "export"]);
    assert!(again.contains("exported to"), "{again}");
    assert!(!again.contains("a copy is in"), "{again}");
    assert!(m.file().exists());
    let edited = format!(
        "{}\n- [ ] by hand\n",
        std::fs::read_to_string(m.file()).unwrap()
    );
    std::fs::write(m.file(), &edited).unwrap();
    let same = m.ok(&["backlog", "export"]);
    assert!(same.contains("up to date"), "{same}");
    assert_eq!(std::fs::read_to_string(m.file()).unwrap(), edited);
}

#[test]
fn a_file_headwork_created_itself_counts_as_imported_so_every_add_exports() {
    let m = Machine::new(true);
    assert!(!m.file().exists());
    for text in ["One", "Two"] {
        let added = m.ok(&["backlog", "add", "me-sim", text]);
        assert!(added.contains("exported to"), "{added}");
        assert!(!added.contains("never imported"), "{added}");
    }
    let written = std::fs::read_to_string(m.file()).unwrap();
    assert!(
        written.contains("- [ ] One") && written.contains("- [ ] Two"),
        "{written}"
    );
}

#[test]
fn a_relative_and_an_absolute_name_of_one_file_are_one_record() {
    let m = Machine::new(false);
    std::fs::write(m.file(), fixture()).unwrap();
    let imported = m.run_in(m.dir.path(), &["backlog", "import", "--file", "backlog.md"]);
    assert!(imported.status.success(), "import");
    let absolute = forward(&m.file());
    let exported = m.ok(&["backlog", "export", "--file", &absolute]);
    assert!(exported.contains("exported to"), "{exported}");
    assert!(!exported.contains("never imported"), "{exported}");
    let relative = m.run_in(
        m.dir.path(),
        &["backlog", "export", "--file", "./backlog.md"],
    );
    assert!(
        String::from_utf8_lossy(&relative.stdout).contains("up to date"),
        "{}",
        String::from_utf8_lossy(&relative.stdout)
    );
}

#[test]
fn an_item_that_cannot_be_written_is_refused_with_the_reason() {
    let m = Machine::new(false);
    for (args, reason) in [
        (
            ["backlog", "add", "Done", "x"],
            "Done, Cancelled or Dropped",
        ),
        (["backlog", "add", "# x", "x"], "must not start with `#`"),
        (["backlog", "add", "me-sim", "  "], "the text is empty"),
        (["backlog", "add", "me-sim", "a\nb"], "must be one line"),
    ] {
        let refused = m.run(&args);
        assert!(!refused.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains(reason),
            "{args:?}: {}",
            String::from_utf8_lossy(&refused.stderr)
        );
    }
    let added = m.ok(&["backlog", "add", "me-sim", "Fine"]);
    let id = id_of(&added);
    let refused = m.run(&["backlog", "edit", &id, "--project", "dropped things"]);
    assert!(!refused.status.success());
    let refused = m.run(&["backlog", "edit", &id, "--text", " "]);
    assert!(!refused.status.success());
    let note = m.ok(&["backlog", "edit", &id, "--append", "  - a note "]);
    assert!(note.contains("Fine"), "{note}");
    assert!(m.ok(&["backlog", "list", "--json"]).contains("\"a note\""));
}

#[test]
fn an_added_text_reads_like_an_imported_line_so_a_later_import_finds_it() {
    let m = Machine::new(true);
    let added = m.ok(&["backlog", "add", "me-sim", "Ship it (due 2026-12-01)"]);
    assert!(added.contains("] Ship it (agent"), "{added}");
    assert!(added.contains("due 2026-12-01"), "{added}");
    let other = m.dir.path().join("other.md");
    std::fs::write(&other, "## me-sim\n\n- [ ] Ship it (due 2026-12-01)\n").unwrap();
    let imported = m.ok(&["backlog", "import", "--file", &forward(&other)]);
    assert!(imported.contains("0 added, 1 already"), "{imported}");
}

#[test]
fn the_owner_column_alone_decides_the_for_you_prefix() {
    let m = Machine::new(true);
    let added = m.ok(&["backlog", "add", "me-sim", "For you (audit): pay the bill"]);
    assert!(added.contains("pay the bill (user"), "{added}");
    assert!(
        std::fs::read_to_string(m.file())
            .unwrap()
            .contains("- [ ] For you: pay the bill")
    );
    let id = id_of(&added);
    let edited = m.ok(&["backlog", "edit", &id, "--owner", "agent"]);
    assert!(edited.contains("pay the bill (agent"), "{edited}");
    let written = std::fs::read_to_string(m.file()).unwrap();
    assert!(written.contains("- [ ] pay the bill"), "{written}");
    assert!(!written.contains("For you"), "{written}");
    let again = m.ok(&["backlog", "edit", &id, "--text", "For you: pay it now"]);
    assert!(again.contains("pay it now (user"), "{again}");
}

#[test]
fn a_file_that_is_not_utf8_is_not_imported_and_the_error_names_it() {
    let m = Machine::new(true);
    std::fs::write(m.file(), [0x23, 0x20, 0xff, 0xfe, 0x0a]).unwrap();
    let refused = m.run(&["backlog", "import"]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("backlog.md") && stderr.contains("not valid UTF-8"),
        "{stderr}"
    );
}

struct World {
    dir: tempfile::TempDir,
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    brief: PathBuf,
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
        .status;
    assert!(status.success(), "git {args:?}");
}

fn world() -> World {
    world_at("backlog.md")
}

fn world_at(backlog_file: &str) -> World {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("demo");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "master"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let file = forward(&dir.path().join(backlog_file));
    let text = format!(
        "[machine]\nhost = \"wmux\"\n\n[backlog]\nfile = \"{file}\"\n\n[project.demo]\nmain = \"{}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\n[watch]\nexit_grace_s = 2\n",
        forward(&main)
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    let brief = dir.path().join("brief.md");
    std::fs::write(&brief, "# Task\n").unwrap();
    std::fs::write(dir.path().join("backlog.md"), "# Backlog\n").unwrap();
    World {
        dir,
        home,
        config,
        store,
        host: FakeHost::new(),
        brief,
    }
}

macro_rules! env {
    ($w:expr) => {
        Env {
            home: &$w.home,
            config: &$w.config,
            host: &$w.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::User,
        }
    };
}

fn request<'a>(brief: &'a Path, slug: &str) -> SpawnRequest<'a> {
    SpawnRequest {
        base: None,
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: "task".to_owned(),
            model: Some(Model::Haiku),
            effort: None,
            in_main: false,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        allow_ask: &[],
        epic: None,
    }
}

#[test]
fn a_task_spawned_for_an_item_finishes_it_when_the_task_closes_and_the_file_follows() {
    let mut w = world();
    let env = env!(w);
    backlog::import(&mut w.store, &w.home, &w.config, None, false, Actor::User).unwrap();
    let change = backlog::add(
        &mut w.store,
        &env,
        &AddRequest {
            project: "demo".to_owned(),
            text: "Build the thing".to_owned(),
            title: None,
            section: None,
            owner: None,
            not_before: None,
            due: None,
            notes: Vec::new(),
            shape: ItemShape::default(),
        },
    )
    .unwrap();
    assert!(
        matches!(change.export, Export::Written { .. }),
        "{:?}",
        change.export
    );
    let id = w.store.backlog_items(&BacklogFilter::default()).unwrap()[0].id;
    let refused = {
        let task = backlog::spawn_linked(
            &mut w.store,
            &env,
            &headwork_adapters::git::FakeGit::new(),
            &request(&w.brief, "sand"),
            Some(id),
            MoveVia::Spawn,
        )
        .unwrap()
        .task;
        assert_eq!(
            w.store.backlog_item(id).unwrap().task.map(|task| task.name),
            Some("demo-sand".to_owned())
        );
        let in_file = std::fs::read_to_string(w.dir.path().join("backlog.md")).unwrap();
        assert!(
            in_file.contains("[in progress: task demo-sand "),
            "{in_file}"
        );
        let second = backlog::spawn_linked(
            &mut w.store,
            &env,
            &headwork_adapters::git::FakeGit::new(),
            &request(&w.brief, "other"),
            Some(id),
            MoveVia::Spawn,
        );
        assert!(second.is_err(), "a live task holds the item");
        assert!(
            w.store.find_task("demo-other").unwrap().is_none(),
            "no task is made for a refused link"
        );
        task
    };
    let report = close(&mut w.store, &env, refused.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::Done);
    assert_eq!(
        item.draft.done_note.as_deref(),
        Some("task demo-sand, no pull request")
    );
    let in_file = std::fs::read_to_string(w.dir.path().join("backlog.md")).unwrap();
    assert!(
        in_file.contains("## Done (last 20)") && in_file.contains("- [x] Build the thing"),
        "{in_file}"
    );
    assert!(
        in_file.contains(": task demo-sand, no pull request)"),
        "{in_file}"
    );
    let kinds: Vec<String> = w
        .store
        .events(EventFilter {
            task: None,
            limit: 300,
        })
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert!(
        kinds.iter().any(|kind| kind == "backlog-moved"),
        "{kinds:?}"
    );
    assert!(
        kinds.iter().any(|kind| kind == "backlog-exported"),
        "{kinds:?}"
    );
}

fn kinds(w: &World) -> Vec<String> {
    w.store
        .events(EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect()
}

fn add_item(store: &mut Store, env: &Env<'_>, text: &str) -> i64 {
    let item = AddRequest {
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
    backlog::add(store, env, &item).unwrap();
    store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .last()
        .unwrap()
        .id
}

#[test]
fn a_spawn_for_an_item_never_analyzed_links_it_while_a_bare_start_is_refused() {
    let mut w = world();
    let env = env!(w);
    let id = add_item(&mut w.store, &env, "Orchestrator's own task");
    let refused = backlog::start(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        id,
    )
    .unwrap_err();
    assert!(refused.to_string().contains("never analyzed"), "{refused}");
    let task = backlog::spawn_linked(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &request(&w.brief, "own"),
        Some(id),
        MoveVia::Spawn,
    )
    .unwrap()
    .task;
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert_eq!(
        item.task.map(|linked| linked.name),
        Some(task.name.to_string())
    );
    assert!(
        !w.store.item_analyzed(id).unwrap(),
        "a spawned task is the item's work and needs no analysis block (decision 2026-11-29-idea-flow-f1)"
    );
}

#[test]
fn a_task_for_an_item_that_is_done_cancelled_or_unknown_is_refused_before_it_exists() {
    let mut w = world();
    let env = env!(w);
    let done = add_item(&mut w.store, &env, "Already done");
    backlog::finish(&mut w.store, &env, done, None).unwrap();
    let dropped = add_item(&mut w.store, &env, "Given up");
    backlog::cancel(&mut w.store, &env, dropped, None).unwrap();
    for (id, slug, words) in [
        (done, "late", "done"),
        (dropped, "gone", "cancelled"),
        (4242, "nobody", "no backlog item"),
    ] {
        let refused = backlog::spawn_linked(
            &mut w.store,
            &env,
            &headwork_adapters::git::FakeGit::new(),
            &request(&w.brief, slug),
            Some(id),
            MoveVia::Spawn,
        )
        .unwrap_err();
        assert!(refused.to_string().contains(words), "{refused}");
        assert!(
            w.store
                .find_task(&format!("demo-{slug}"))
                .unwrap()
                .is_none(),
            "no task is made for a refused link"
        );
    }
}

#[test]
fn a_failing_export_after_a_close_is_logged_and_the_close_still_succeeds() {
    let mut w = world_at("blocker/backlog.md");
    std::fs::write(w.dir.path().join("blocker"), "a file, not a folder").unwrap();
    let env = env!(w);
    let spawned = backlog::spawn_linked(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &request(&w.brief, "sand"),
        None,
        MoveVia::Spawn,
    )
    .unwrap();
    let report = close(&mut w.store, &env, spawned.task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(
        kinds(&w).iter().any(|kind| kind == "backlog-export-failed"),
        "{:?}",
        kinds(&w)
    );
}

#[cfg(windows)]
#[test]
fn an_export_that_keeps_failing_to_commit_makes_one_copy_and_one_event() {
    use std::os::windows::fs::OpenOptionsExt;

    let mut w = world();
    let env = env!(w);
    backlog::import(&mut w.store, &w.home, &w.config, None, false, Actor::User).unwrap();
    add_item(&mut w.store, &env, "first");
    let file = w.dir.path().join("backlog.md");
    std::fs::write(&file, "# Backlog\n\nedited by hand\n").unwrap();
    let _held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&file)
        .unwrap();
    let second = AddRequest {
        project: "demo".to_owned(),
        text: "second".to_owned(),
        title: None,
        section: None,
        owner: None,
        not_before: None,
        due: None,
        notes: Vec::new(),
        shape: ItemShape::default(),
    };
    let change = backlog::add(&mut w.store, &env, &second).unwrap();
    assert!(matches!(change.export, Export::Failed { .. }), "{change:?}");
    for _ in 0..2 {
        let failed = backlog::export(&mut w.store, &w.home, &w.config, None, Actor::User);
        assert!(failed.is_err(), "{failed:?}");
    }
    let copies = std::fs::read_dir(w.home.root().join("backlog-backups"))
        .unwrap()
        .filter(|entry| {
            std::fs::read_to_string(entry.as_ref().unwrap().path())
                .unwrap()
                .contains("edited by hand")
        })
        .count();
    assert_eq!(copies, 1);
    let events = kinds(&w)
        .iter()
        .filter(|kind| *kind == "backlog-export-overwrote")
        .count();
    assert_eq!(
        events, 2,
        "one for the original file, one for the hand edit"
    );
}

fn moved_machine(leave_pointer: bool) -> (Machine, PathBuf) {
    let m = Machine::new(false);
    let old = m.dir.path().join("todo.md");
    std::fs::write(&old, fixture()).unwrap();
    let config = m.home().join("config.toml");
    let base = "[machine]\nhost = \"wmux\"\n";
    std::fs::write(
        &config,
        format!("{base}\n[todo]\nfile = \"{}\"\n", forward(&old)),
    )
    .unwrap();
    m.ok(&["backlog", "import"]);
    m.ok(&["backlog", "export"]);
    std::fs::write(
        &config,
        format!(
            "{base}\n[backlog]\nfile = \"{}\"\nleave_pointer = {leave_pointer}\n",
            forward(&m.file())
        ),
    )
    .unwrap();
    (m, old)
}

#[test]
fn an_export_to_a_new_file_moves_the_list_and_leaves_the_old_file_as_it_was() {
    let (m, old) = moved_machine(false);
    let before = std::fs::read_to_string(&old).unwrap();
    let moved = m.ok(&["backlog", "export"]);
    assert!(moved.contains("left as it was"), "{moved}");
    assert_eq!(
        std::fs::read_to_string(&old).unwrap(),
        before,
        "the old file is untouched"
    );
    assert_eq!(
        std::fs::read_to_string(m.file()).unwrap(),
        before,
        "the new file holds the list"
    );
    assert!(
        m.ok(&["log"]).contains("backlog-file-moved"),
        "the move is logged"
    );
    let id = id_of(&m.ok(&["backlog", "add", "headwork", "a later item"]));
    assert!(!id.is_empty(), "added");
    assert!(
        std::fs::read_to_string(m.file())
            .unwrap()
            .contains("a later item"),
        "the new file follows"
    );
    assert_eq!(
        std::fs::read_to_string(&old).unwrap(),
        before,
        "later exports leave the old file alone"
    );
}

#[test]
fn with_leave_pointer_the_old_file_keeps_one_pointer_line_and_its_text_is_backed_up() {
    let (m, old) = moved_machine(true);
    let before = std::fs::read_to_string(&old).unwrap();
    let kept = m.backups();
    let moved = m.ok(&["backlog", "export"]);
    assert!(moved.contains("which now points here"), "{moved}");
    let pointer = std::fs::read_to_string(&old).unwrap();
    assert_eq!(pointer.lines().count(), 1, "{pointer}");
    assert!(
        pointer.contains("/backlog.md, generated by headwork"),
        "{pointer}"
    );
    assert_eq!(m.backups(), kept + 1, "the old text is copied first");
    let mut copies: Vec<PathBuf> = std::fs::read_dir(m.home().join("backlog-backups"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    copies.sort();
    assert_eq!(
        std::fs::read_to_string(copies.last().unwrap()).unwrap(),
        before
    );
    m.ok(&["backlog", "add", "headwork", "a later item"]);
    assert_eq!(
        std::fs::read_to_string(&old).unwrap(),
        pointer,
        "the pointer is written once"
    );
    assert_eq!(m.backups(), kept + 1);
}

#[test]
fn an_export_to_another_file_by_name_is_never_a_move() {
    let m = Machine::new(true);
    m.ok(&["backlog", "add", "headwork", "an item"]);
    let preview = m.dir.path().join("preview.md");
    let written = m.ok(&["backlog", "export", "--file", preview.to_str().unwrap()]);
    assert!(!written.contains("moved"), "{written}");
    let configured = std::fs::read_to_string(m.file()).unwrap();
    m.ok(&["backlog", "add", "headwork", "a second item"]);
    let after = std::fs::read_to_string(m.file()).unwrap();
    assert!(after.contains("a second item"), "{after}");
    assert_ne!(after, configured, "the configured file follows the store");
    assert!(
        !m.ok(&["log"]).contains("backlog-file-moved"),
        "no move is logged"
    );
}

#[test]
fn a_pointer_that_cannot_be_written_stops_the_move_and_the_next_export_retries_it() {
    let (m, old) = moved_machine(true);
    let before = std::fs::read_to_string(&old).unwrap();
    let blocker = m.home().join("backlog-backups");
    std::fs::remove_dir_all(&blocker).unwrap();
    std::fs::write(&blocker, "not a folder").unwrap();
    let failed = m.run(&["backlog", "export"]);
    assert!(!failed.status.success(), "the copy fails");
    assert_eq!(
        std::fs::read_to_string(&old).unwrap(),
        before,
        "the old file is as it was"
    );
    assert!(!m.file().exists(), "the new file waits for the move");
    std::fs::remove_file(&blocker).unwrap();
    let moved = m.ok(&["backlog", "export"]);
    assert!(moved.contains("which now points here"), "{moved}");
    assert_eq!(std::fs::read_to_string(&old).unwrap().lines().count(), 1);
    assert!(
        std::fs::read_to_string(m.file()).unwrap().contains("##"),
        "the new file holds the list"
    );
}

#[test]
fn a_copied_new_file_is_imported_first_and_then_moved_with_the_pointer() {
    let (m, old) = moved_machine(true);
    std::fs::copy(&old, m.file()).unwrap();
    let refused = m.run(&["backlog", "export"]);
    assert!(
        !refused.status.success(),
        "a copy never imported is refused"
    );
    assert!(
        String::from_utf8_lossy(&refused.stdout).contains("never imported"),
        "{}",
        String::from_utf8_lossy(&refused.stdout)
    );
    m.ok(&["backlog", "import"]);
    let moved = m.ok(&["backlog", "export"]);
    assert!(moved.contains("which now points here"), "{moved}");
    assert_eq!(std::fs::read_to_string(&old).unwrap().lines().count(), 1);
}

#[test]
fn pointing_back_at_the_old_file_overwrites_the_pointer_without_a_copy() {
    let (m, old) = moved_machine(true);
    m.ok(&["backlog", "export"]);
    let kept = m.backups();
    let config = m.home().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[machine]\nhost = \"wmux\"\n\n[backlog]\nfile = \"{}\"\n",
            forward(&old)
        ),
    )
    .unwrap();
    let back = m.ok(&["backlog", "export"]);
    assert!(!back.contains("a copy is in"), "{back}");
    assert_eq!(
        m.backups(),
        kept,
        "the pointer is not taken for a hand edit"
    );
    assert!(
        std::fs::read_to_string(&old).unwrap().contains("##"),
        "the list is back"
    );
}

#[test]
fn the_status_commands_move_an_item_through_the_guard() {
    let m = Machine::new(false);
    let id = id_of(&m.ok(&["backlog", "add", "me-sim", "Move me"]));
    let refused = m.run(&["backlog", "start", &id]);
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("never analyzed"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let blocked = m.ok(&[
        "backlog",
        "block",
        &id,
        "--reason",
        "event",
        "--note",
        "the release",
    ]);
    assert!(
        blocked.contains("blocked (event: the release)"),
        "{blocked}"
    );
    let wrong = m.run(&[
        "backlog",
        "block",
        &id,
        "--reason",
        "task_lost",
        "--note",
        "x",
    ]);
    assert!(
        !wrong.status.success(),
        "a blocked item is not blocked again"
    );
    assert!(
        m.ok(&["backlog", "list", "--status", "blocked"])
            .contains("Move me"),
        "listed by status"
    );
    let unblocked = m.ok(&["backlog", "unblock", &id]);
    assert!(!unblocked.contains("blocked"), "{unblocked}");
    let as_orchestrator = m.run_as(
        m.dir.path(),
        Some("orchestrator"),
        &["backlog", "cancel", &id],
    );
    assert!(
        String::from_utf8_lossy(&as_orchestrator.stderr).contains("only with a reason"),
        "{}",
        String::from_utf8_lossy(&as_orchestrator.stderr)
    );
    let as_worker = m.run_as(
        m.dir.path(),
        Some("worker"),
        &["backlog", "cancel", &id, "--reason", "x"],
    );
    assert!(
        String::from_utf8_lossy(&as_worker.stderr)
            .contains("only the item its own task is linked to"),
        "{}",
        String::from_utf8_lossy(&as_worker.stderr)
    );
    m.ok(&["backlog", "cancel", &id, "--reason", "not wanted"]);
    assert!(
        m.ok(&["backlog", "list", "--status", "cancelled"])
            .contains("Move me"),
        "cancelled"
    );
    assert!(
        !m.ok(&["backlog", "list"]).contains("Move me"),
        "the default lists open items"
    );
    let done_cancel = m.run(&["backlog", "cancel", &id]);
    assert!(!done_cancel.status.success(), "already cancelled");
    m.ok(&["backlog", "reopen", &id]);
    m.ok(&["backlog", "done", &id, "--note", "by hand"]);
    let cancel_done = m.run(&["backlog", "cancel", &id]);
    assert!(
        String::from_utf8_lossy(&cancel_done.stderr).contains("never cancelled"),
        "{}",
        String::from_utf8_lossy(&cancel_done.stderr)
    );
    let moves = m.ok(&["log"]);
    assert!(moves.contains("backlog-moved"), "{moves}");
}

#[test]
fn a_session_the_store_does_not_know_may_only_list_whatever_role_it_claims() {
    let m = Machine::new(false);
    let id = id_of(&m.ok(&["backlog", "add", "me-sim", "Guarded"]));
    for role in [None, Some("bogus"), Some("worker"), Some("orchestrator")] {
        for args in [
            vec!["backlog", "done", id.as_str()],
            vec!["backlog", "add", "me-sim", "Sneaky"],
            vec!["backlog", "import", "--dry-run"],
        ] {
            let refused = m.run_in_session(role, &args);
            assert!(!refused.status.success(), "{role:?} {args:?}");
            assert!(
                String::from_utf8_lossy(&refused.stderr)
                    .contains("names a session headwork does not know"),
                "{role:?} {args:?}: {}",
                String::from_utf8_lossy(&refused.stderr)
            );
        }
        let listed = m.run_in_session(role, &["backlog", "list"]);
        assert!(listed.status.success(), "{role:?}: a listing still works");
    }
}

fn json_items(m: &Machine, extra: &[&str]) -> serde_json::Value {
    let mut args = vec!["backlog", "list", "--status", "all", "--json"];
    args.extend_from_slice(extra);
    serde_json::from_str(&m.ok(&args)).unwrap()
}

#[test]
fn the_cli_adds_epics_children_and_dependencies_and_lists_them() {
    let m = Machine::new(false);
    m.ok(&["backlog", "add", "demo", "the epic", "--epic"]);
    m.ok(&["backlog", "add", "demo", "first", "--parent", "1"]);
    m.ok(&[
        "backlog", "add", "demo", "second", "--parent", "1", "--after", "2",
    ]);
    m.ok(&["backlog", "add", "demo", "outside"]);
    let all = json_items(&m, &[]);
    assert_eq!(all[0]["kind"], "epic");
    assert_eq!(all[1]["parent"], 1);
    assert_eq!(all[2]["deps"], serde_json::json!([2]));
    assert_eq!(all[2]["status"], "blocked");
    assert_eq!(all[2]["blocked_reason"], "depends");
    let children = json_items(&m, &["--epic", "1"]);
    assert_eq!(children.as_array().unwrap().len(), 2, "{children}");

    m.ok(&["backlog", "depend", "4", "--on", "2", "--on", "3"]);
    assert_eq!(json_items(&m, &[])[3]["deps"], serde_json::json!([2, 3]));
    let cycle = m.run(&["backlog", "depend", "2", "--on", "4"]);
    assert!(!cycle.status.success());
    assert!(
        String::from_utf8_lossy(&cycle.stderr).contains("cycle"),
        "{}",
        String::from_utf8_lossy(&cycle.stderr)
    );
    m.ok(&["backlog", "undepend", "4", "--on", "3"]);
    m.ok(&["backlog", "done", "2", "--note", "built"]);
    let all = json_items(&m, &[]);
    assert_eq!(all[2]["status"], "backlog", "freed when the first is done");
    assert_eq!(all[3]["status"], "backlog");
    let line = m.ok(&["backlog", "list"]);
    assert!(line.contains("after #2"), "{line}");

    let worker = m.run_as(
        m.dir.path(),
        Some("worker"),
        &["backlog", "depend", "4", "--on", "1"],
    );
    assert!(
        !worker.status.success(),
        "a worker does not order the backlog"
    );
}

fn analysis_world() -> World {
    let mut w = world();
    let notes = forward(&w.dir.path().join("notes"));
    let text = format!(
        "[machine]\nhost = \"wmux\"\n\n[hooks]\nbrief_writable = [\"{notes}\"]\n\n[project.demo]\nmain = \"{}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n",
        forward(&w.dir.path().join("demo"))
    );
    std::fs::write(w.dir.path().join("home").join("config.toml"), &text).unwrap();
    w.config = Config::parse_tuned(&text, "test").unwrap();
    w
}

fn cli(w: &World, args: &[&str]) -> Output {
    Command::new(std::env!("CARGO_BIN_EXE_headwork"))
        .current_dir(w.dir.path())
        .args(args)
        .env("HEADWORK_HOME", w.dir.path().join("home"))
        .env("HEADWORK_CLAUDE_JSON", w.dir.path().join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", w.dir.path().join(".claude"))
        .env_remove("HEADWORK_ROLE")
        .env_remove("HEADWORK_SESSION")
        .output()
        .unwrap()
}

fn cli_ok(w: &World, args: &[&str]) -> String {
    let output = cli(w, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn add_in(w: &mut World, project: &str, text: &str, parent: Option<i64>, epic: bool) -> i64 {
    let env = env!(w);
    backlog::add(
        &mut w.store,
        &env,
        &AddRequest {
            project: project.to_owned(),
            text: text.to_owned(),
            title: None,
            section: None,
            owner: None,
            not_before: None,
            due: None,
            notes: Vec::new(),
            shape: ItemShape {
                kind: epic.then_some(headwork_core::backlog::ItemKind::Epic),
                parent,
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

#[test]
fn the_cli_analyze_reports_each_item_in_text_and_json_and_later_parks_an_item_in_review() {
    let mut w = analysis_world();
    let epic = add_in(&mut w, "demo", "Holder", None, true);
    let child = add_in(&mut w, "demo", "A child", Some(epic), false);
    let mine = add_in(&mut w, "demo", "For you: mine", None, false);
    let elsewhere = add_in(&mut w, "nowhere", "Elsewhere", None, false);
    let idea = add_in(&mut w, "demo", "Weigh me", None, false);
    let env = env!(w);
    let spawned = backlog::analyze(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &[idea],
        None,
    )
    .unwrap();
    let analyzer = spawned[0].spawned.as_ref().unwrap().task.clone();
    let task = w.store.find_task(&analyzer).unwrap().unwrap();
    w.store
        .transition(
            task.id,
            &headwork_core::Trigger::ForceClose,
            Actor::Orchestrator,
        )
        .unwrap();
    w.store
        .transition(
            task.id,
            &headwork_core::Trigger::Cleaned(headwork_core::lifecycle::CleanupFacts {
                pane_gone: true,
                processes_gone: true,
                worktree: headwork_core::lifecycle::WorktreeEnd::Removed,
            }),
            Actor::Tick,
        )
        .unwrap();
    let ids = [child, mine, elsewhere].map(|id| id.to_string());
    let text = cli_ok(&w, &["backlog", "analyze", &ids[0], &ids[1], &ids[2]]);
    assert!(
        text.contains(&format!(
            "#{child} not analyzed: #{child} belongs to epic #{epic}'s plan"
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!("#{mine} not analyzed")) && text.contains("For you"),
        "{text}"
    );
    assert!(
        text.contains(&format!("#{elsewhere} not analyzed"))
            && text.contains("not a project headwork runs"),
        "{text}"
    );
    let json: serde_json::Value = serde_json::from_str(&cli_ok(
        &w,
        &["backlog", "analyze", &ids[0], &ids[2], "--json"],
    ))
    .unwrap();
    assert_eq!(json.as_array().unwrap().len(), 2, "{json}");
    assert_eq!(json[0]["item"], serde_json::json!(child), "{json}");
    assert!(
        json[1]["refused"]
            .as_str()
            .unwrap()
            .contains("not a project"),
        "{json}"
    );
    let usage = cli(&w, &["backlog", "analyze"]);
    assert!(!usage.status.success(), "analyze needs an id");
    let parked = cli_ok(&w, &["backlog", "later", &idea.to_string()]);
    assert!(parked.contains("Weigh me"), "{parked}");
    assert_eq!(
        w.store.backlog_item(idea).unwrap().draft.status,
        BacklogStatus::Backlog
    );
    let refused = cli(&w, &["backlog", "later", &idea.to_string(), "--json"]);
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("already backlog"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let retried = cli(&w, &["backlog", "retry", &idea.to_string()]);
    assert!(
        !retried.status.success()
            && String::from_utf8_lossy(&retried.stderr).contains(&format!("#{idea}")),
        "{}",
        String::from_utf8_lossy(&retried.stderr)
    );
    let mine_blocked = cli(&w, &["backlog", "later", &mine.to_string()]);
    assert!(
        !mine_blocked.status.success(),
        "an item in the backlog is not parked"
    );
}

#[test]
fn the_cli_marks_an_item_groomed_and_unmarks_it_and_refuses_a_done_one() {
    let m = Machine::new(false);
    m.ok(&["backlog", "add", "me-sim", "Plan me"]);
    m.ok(&["backlog", "add", "me-sim", "Finish me"]);
    let marked = m.ok(&["backlog", "edit", "1", "--groomed", "on"]);
    assert!(marked.contains("groomed"), "{marked}");
    let json: serde_json::Value =
        serde_json::from_str(&m.ok(&["backlog", "list", "--json"])).unwrap();
    assert_eq!(json[0]["groomed"], serde_json::json!(true), "{json}");
    assert_eq!(json[1]["groomed"], serde_json::json!(false), "{json}");
    m.ok(&["backlog", "edit", "1", "--groomed", "off"]);
    let json: serde_json::Value =
        serde_json::from_str(&m.ok(&["backlog", "list", "--json"])).unwrap();
    assert_eq!(
        json[0]["groomed"],
        serde_json::json!(false),
        "off clears it"
    );
    assert!(
        !m.run(&["backlog", "edit", "1", "--groomed", "maybe"])
            .status
            .success(),
        "only on or off"
    );
    m.ok(&["backlog", "done", "2"]);
    let refused = m.run(&["backlog", "edit", "2", "--groomed", "on"]);
    assert!(!refused.status.success(), "a done item takes no mark");
    let why = String::from_utf8_lossy(&refused.stderr);
    assert!(
        why.contains("only an open item takes the groomed mark"),
        "{why}"
    );
}

#[test]
fn the_cli_flags_an_item_for_the_night_lists_the_flagged_and_switches_night() {
    let m = Machine::new(false);
    m.ok(&["backlog", "add", "me-sim", "Overnight work"]);
    m.ok(&["backlog", "add", "me-sim", "Daytime work"]);
    let raw = m.run(&["backlog", "edit", "1", "--night", "on"]);
    assert!(
        !raw.status.success(),
        "an item never analyzed takes no flag"
    );
    let why = String::from_utf8_lossy(&raw.stderr);
    assert!(why.contains("backlog analyze"), "{why}");
    Store::open(&m.dir.path().join("home").join("state.db"))
        .unwrap()
        .append_event(
            Actor::Worker,
            None,
            None,
            "backlog-moved",
            &serde_json::json!({ "item": 1, "kind": "analysis" }),
        )
        .unwrap();
    let edited = m.ok(&["backlog", "edit", "1", "--night", "on"]);
    assert!(edited.contains("night"), "{edited}");
    let listed = m.ok(&["backlog", "list", "--night"]);
    assert!(
        listed.contains("Overnight work") && listed.contains("night"),
        "{listed}"
    );
    assert!(!listed.contains("Daytime work"), "{listed}");
    let json: serde_json::Value =
        serde_json::from_str(&m.ok(&["backlog", "list", "--json"])).unwrap();
    assert_eq!(json[0]["night_ok"], serde_json::json!(true), "{json}");
    assert_eq!(json[1]["night_ok"], serde_json::json!(false), "{json}");
    m.ok(&["backlog", "edit", "1", "--night", "off"]);
    assert!(
        m.ok(&["backlog", "list", "--night"])
            .contains("no matching"),
        "off clears it"
    );
    assert!(
        !m.run(&["backlog", "edit", "1", "--night", "maybe"])
            .status
            .success()
    );

    let on = m.ok(&["night", "on"]);
    assert!(
        on.contains("night is on") && on.contains("switched on until"),
        "{on}"
    );
    let shown: serde_json::Value = serde_json::from_str(&m.ok(&["night", "--json"])).unwrap();
    assert_eq!(shown["active"], serde_json::json!(true), "{shown}");
    assert_eq!(shown["by"], "switch", "{shown}");
    let off = m.ok(&["night", "off"]);
    assert!(
        off.contains("night is off") && off.contains("switched off until"),
        "{off}"
    );
    let shown: serde_json::Value = serde_json::from_str(&m.ok(&["night", "--json"])).unwrap();
    assert_eq!(shown["active"], serde_json::json!(false), "{shown}");
}

#[test]
fn the_cli_relates_two_items_and_refuses_one_item_twice() {
    let m = Machine::new(true);
    let first = id_of(&m.ok(&["backlog", "add", "me-sim", "First"]));
    let second = id_of(&m.ok(&["backlog", "add", "me-sim", "Second"]));
    m.ok(&["backlog", "relate", &first, "--duplicate-of", &second]);
    let listed = m.ok(&["backlog", "list", "--json"]);
    assert!(
        listed.contains(&format!("Duplicate of #{second}")),
        "{listed}"
    );
    assert!(
        listed.contains(&format!("Duplicated by #{first}")),
        "{listed}"
    );
    assert!(
        !m.run(&["backlog", "relate", &first, "--see-also", &first])
            .status
            .success()
    );
    assert!(!m.run(&["backlog", "relate", &first]).status.success());
}

#[expect(
    clippy::too_many_lines,
    reason = "one scenario builds every kind of output"
)]
fn ticket_store(m: &Machine) -> (Store, i64) {
    use headwork_core::backlog::{BacklogActor, MoveVia, Target, parse};
    use headwork_core::lifecycle::{CleanupFacts, WorktreeEnd};
    use headwork_core::review::{Instance, Level, NodeId};
    use headwork_core::{NodeState, Severity, Trigger};
    use headwork_store::{BacklogMove, NewFinding, NewTask, PrSeen};
    let path = Path::new(std::env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config =
        Config::parse_tuned(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open(&m.home().join("state.db")).unwrap();
    store.sync_projects(&config).unwrap();
    let mut draft = parse("## me-sim\n\n- [ ] Ticket under test\n")
        .items
        .remove(0);
    draft.status = BacklogStatus::Backlog;
    let id = store
        .add_backlog_item_shaped(
            &draft,
            Actor::Orchestrator,
            BacklogActor::Orchestrator,
            None,
            &ItemShape::default(),
        )
        .unwrap()
        .id;
    let mut make = |slug: &str| {
        store
            .create_task(
                &config,
                &NewTask {
                    request: TaskRequest {
                        project: ProjectName::new("me-sim").unwrap(),
                        slug: Slug::new(slug).unwrap(),
                        kind: "task".to_owned(),
                        model: None,
                        effort: None,
                        in_main: false,
                        keep: false,
                        close: headwork_core::CloseMode::Silent,
                        review: None,
                        decision: None,
                        merge: headwork_core::MergeMode::Ask,
                    },
                    brief_path: format!("briefs/me-sim-{slug}.md"),
                    depends_on: None,
                    permission_mode: PermissionMode::Auto,
                    shape: headwork_core::TaskShape::Plain,
                },
                Actor::Orchestrator,
            )
            .unwrap()
    };
    let analyzer = make("weigh");
    let worker = make("work");
    let respawned = make("work-2");
    let reviewer = make("review-part");
    let start = |via, link| BacklogMove {
        link,
        ..BacklogMove::new(
            Target::InProgress,
            BacklogActor::Orchestrator,
            Actor::Orchestrator,
            true,
        )
        .with_via(via)
    };
    store
        .set_task_epic(analyzer.id, id, Actor::Orchestrator)
        .unwrap();
    store
        .move_backlog_item(id, &start(MoveVia::Analyze, Some(analyzer.id)))
        .unwrap();
    store
        .transition(analyzer.id, &Trigger::ForceClose, Actor::Orchestrator)
        .unwrap();
    store
        .transition(
            analyzer.id,
            &Trigger::Cleaned(CleanupFacts {
                pane_gone: true,
                processes_gone: true,
                worktree: WorktreeEnd::Removed,
            }),
            Actor::Tick,
        )
        .unwrap();
    store
        .move_backlog_item(
            id,
            &BacklogMove::new(Target::Backlog, BacklogActor::User, Actor::User, true),
        )
        .unwrap();
    store
        .move_backlog_item(id, &start(MoveVia::Spawn, Some(worker.id)))
        .unwrap();
    store
        .count_respawn(id, Some(worker.id), respawned.id, Actor::Orchestrator)
        .unwrap();
    store
        .record_pr(
            worker.id,
            &PrSeen {
                repo: "Ivan091/headwork",
                number: 7,
                url: "https://github.com/Ivan091/headwork/pull/7",
                state: "merged",
            },
            Actor::Tick,
        )
        .unwrap();
    let review = store
        .request_review(worker.id, "code", Level::Standard, "", Actor::Hook)
        .unwrap();
    store
        .set_review_target(review.id, Some(reviewer.id), "b", "h", Actor::Hook)
        .unwrap();
    store
        .finish_review_node(
            &review,
            &Instance {
                node: NodeId::new("correctness").unwrap(),
                item: 0,
            },
            NodeState::Done,
            &[NewFinding {
                file: None,
                line: None,
                severity: Severity::Nit,
                summary: "one",
                scenario: "x",
            }],
            &[],
            Actor::Worker,
        )
        .unwrap();
    (store, id)
}

#[test]
fn the_cli_shows_an_items_ticket_page_as_text_and_json() {
    let m = Machine::new(false);
    m.ok(&["backlog", "list"]);
    let (store, id) = ticket_store(&m);
    drop(store);
    let text = m.ok(&["backlog", "show", &id.to_string()]);
    for wanted in [
        "Ticket under test",
        "Fields",
        "Activity",
        "me-sim-weigh role=analyzer",
        "me-sim-work role=worker",
        "live",
        "me-sim-work-2 role=respawn",
        "me-sim-review-part role=reviewer",
        "Ivan091/headwork#7 merged",
        "findings: 1 open",
        "panel: http://127.0.0.1:",
    ] {
        assert!(text.contains(wanted), "{wanted}: {text}");
    }
    for absent in [
        "none",
        "Dependencies",
        "Children",
        "Asks",
        "Recaps",
        "Reports",
        "Replaced outputs",
    ] {
        assert!(!text.contains(absent), "{absent}: {text}");
    }
    let json: serde_json::Value =
        serde_json::from_str(&m.ok(&["backlog", "show", &id.to_string(), "--json"])).unwrap();
    assert_eq!(json["id"], id);
    assert_eq!(json["tasks"].as_array().unwrap().len(), 4, "{json}");
    assert_eq!(json["prs"][0]["number"], 7);
    assert_eq!(json["reviews"][0]["findings_total"], 1);
    let missing = m.run(&["backlog", "show", "999"]);
    assert!(!missing.status.success());
    let why = String::from_utf8_lossy(&missing.stderr);
    assert!(why.contains("no backlog item with id 999"), "{why}");
}

#[test]
fn the_cli_stores_lists_and_shows_an_items_outputs() {
    let m = Machine::new(false);
    m.ok(&["backlog", "list"]);
    let (store, id) = ticket_store(&m);
    drop(store);
    let id = id.to_string();
    let stored = m.ok(&[
        "backlog",
        "output",
        "add",
        &id,
        "--kind",
        "note",
        "--title",
        "Remember",
        "--body",
        "The cache is cold.",
    ]);
    assert!(stored.contains("stored output 1 (note)"), "{stored}");
    let listed = m.ok(&["backlog", "output", "list", &id]);
    assert!(
        listed.contains("Reports")
            && listed.contains("Remember")
            && listed.contains("/outputs/1/view"),
        "{listed}"
    );
    let shown = m.ok(&["backlog", "show", &id]);
    assert!(
        shown.contains("Reports") && shown.contains("Remember"),
        "{shown}"
    );
    m.ok(&[
        "backlog",
        "output",
        "add",
        &id,
        "--kind",
        "note",
        "--title",
        "Remember",
        "--body",
        "Now warm.",
    ]);
    let json: serde_json::Value =
        serde_json::from_str(&m.ok(&["backlog", "output", "list", &id, "--json"])).unwrap();
    assert_eq!(json["current"][0]["body"], "Now warm.", "{json}");
    assert_eq!(json["history"][0]["body"], "The cache is cold.", "{json}");
    let refused = m.run(&[
        "backlog", "output", "add", "999", "--kind", "note", "--title", "x", "--body", "y",
    ]);
    assert!(!refused.status.success(), "an unknown item is refused");
}

fn titled_request(text: &str, title: Option<&str>) -> AddRequest {
    AddRequest {
        project: "demo".to_owned(),
        text: text.to_owned(),
        title: title.map(str::to_owned),
        section: None,
        owner: None,
        not_before: None,
        due: None,
        notes: Vec::new(),
        shape: ItemShape::default(),
    }
}

#[test]
fn an_added_item_takes_the_given_title_or_one_cut_from_its_text() {
    let mut w = world();
    let env = env!(w);
    backlog::add(
        &mut w.store,
        &env,
        &titled_request("Long text. With a second sentence", Some("Chosen title")),
    )
    .unwrap();
    backlog::add(
        &mut w.store,
        &env,
        &titled_request("Cut from here. Rest is the description", None),
    )
    .unwrap();
    let titles: Vec<String> = w
        .store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .into_iter()
        .map(|item| item.title)
        .collect();
    assert_eq!(titles, ["Chosen title", "Cut from here"]);
}

#[test]
fn a_title_over_seventy_characters_adds_nothing() {
    let mut w = world();
    let env = env!(w);
    let refused = backlog::add(
        &mut w.store,
        &env,
        &titled_request("Text", Some(&"x".repeat(71))),
    );
    assert!(refused.is_err(), "a 71-character title is refused");
    assert!(
        w.store
            .backlog_items(&BacklogFilter::default())
            .unwrap()
            .is_empty(),
        "nothing was added"
    );
}
