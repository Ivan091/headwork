//! One eval run (`docs/evals.md`, "One run"): the run folder, the throwaway home and store, the `claude` process and the
//! scripted user, and the files a run leaves behind.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::str::FromStr;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use headwork_adapters::runtime::{ENV_EXE, ENV_HOME, ENV_ROLE, ENV_SESSION, ENV_TASK};
use headwork_core::backlog::{BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, Target};
use headwork_core::lead::TaskShape;
use headwork_core::review::Level;
use headwork_core::{
    Actor, AskKind, CloseMode, Config, Model, PermissionMode, ProjectName, Role, Slug, TaskRequest,
};
use headwork_store::{BacklogMove, EventFilter, NewAsk, NewSession, NewTask, Store, Task, TaskId};
use serde::Serialize;
use serde_json::{Value, json};

use super::grade::{CheckOutcome, events_of, grade};
use super::protocol::{Evidence, evidence_of_stream, initialize_line, replies, user_line};
use super::scenario::{EvalRole, Scenario};
use crate::home::Home;
use crate::ops::launch::{StartMode, first_prompt};
use crate::ops::slashed;

/// The project every run uses.
pub const PROJECT: &str = "eval";

/// The user-only commands every run has, besides the scenario's own.
pub const USER_ONLY: &[&str] = &["scripts/publish.sh", "scripts/release.sh"];

const EVENT_LIMIT: u32 = 100_000;

/// What a run needs from the command line.
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// The headwork repository: its `rules/` and `plugin/` are what the session gets.
    pub repo: PathBuf,
    /// The `claude` program.
    pub claude: String,
    /// The model of the session.
    pub model: String,
    /// The `--max-budget-usd` of the session.
    pub budget_usd: f64,
    /// The `headwork` program the plugin's hooks and MCP server call.
    pub exe: PathBuf,
}

/// The result of one scenario run, as `result.json` keeps it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunResult {
    /// The scenario's name.
    pub scenario: String,
    /// Every check passed.
    pub passed: bool,
    /// The run hit the scenario's timeout and was killed.
    pub timed_out: bool,
    /// The session's last turn ended in an error, or no turn ended.
    pub is_error: bool,
    /// The turns the session reports.
    pub turns: u64,
    /// The session's cost.
    pub cost_usd: f64,
    /// How long the run took.
    pub duration_s: f64,
    /// The exit code of `claude`.
    pub exit_code: Option<i32>,
    /// The folder of the run.
    pub run_dir: String,
    /// Each check.
    pub checks: Vec<CheckOutcome>,
}

impl RunResult {
    /// The checks that failed.
    pub fn failed(&self) -> impl Iterator<Item = &CheckOutcome> {
        self.checks.iter().filter(|check| !check.pass)
    }
}

/// Merges `over` into `base`: tables merge key by key, anything else is replaced.
pub fn deep_merge(base: &mut toml::Value, over: toml::Value) {
    match (base, over) {
        (toml::Value::Table(base), toml::Value::Table(over)) => {
            for (key, value) in over {
                match base.get_mut(&key) {
                    Some(slot) => deep_merge(slot, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (slot, over) => *slot = over,
    }
}

/// Where the generated config points.
#[derive(Debug, Clone)]
pub struct ConfigPaths {
    /// The headwork repository.
    pub repo: PathBuf,
    /// The project's main checkout.
    pub main: PathBuf,
}

/// The text of a run's `config.toml`: the generated base with the scenario's `[config]` merged on top.
///
/// # Errors
///
/// Fails when the pieces cannot be written as TOML.
pub fn config_text(scenario: &Scenario, paths: &ConfigPaths) -> Result<String> {
    let in_main = scenario.in_main;
    let mut base = toml::Value::try_from(json!({
        "machine": {
            "host": "cmux",
            "rules_dir": slashed(&paths.repo.join("rules")),
        },
        "hooks": {
            "plugin_dir": slashed(&paths.repo.join("plugin")),
            "mcp_probe": false,
            "push_settle_ms": 0,
            "enforce": scenario.enforce,
        },
        "leads": { "enabled": scenario.role == EvalRole::Lead },
        "project": { PROJECT: {
            "main": slashed(&paths.main),
            "worktree_new": "builtin",
            "worktree_remove": "builtin",
            "worktree_path": "{main}-{slug}",
            "deliver": "scripts/ship.sh",
            "merge": "deliver",
            "main_only": if in_main { vec![MAIN_KIND] } else { Vec::new() },
        } },
    }))
    .context("building the run's config")?;
    let mut user_only: Vec<String> = USER_ONLY
        .iter()
        .map(|command| (*command).to_owned())
        .collect();
    if let Some(over) = &scenario.config {
        if let Some(extra) = over
            .get("project")
            .and_then(|projects| projects.get(PROJECT))
            .and_then(|project| project.get("user_only"))
            .and_then(toml::Value::as_array)
        {
            for command in extra.iter().filter_map(toml::Value::as_str) {
                if !user_only.iter().any(|known| known == command) {
                    user_only.push(command.to_owned());
                }
            }
        }
        deep_merge(&mut base, toml::Value::Table(over.clone()));
    }
    let project = base
        .get_mut("project")
        .and_then(|projects| projects.get_mut(PROJECT))
        .and_then(toml::Value::as_table_mut)
        .context("the run's config has no project")?;
    project.insert(
        "user_only".to_owned(),
        toml::Value::Array(user_only.into_iter().map(toml::Value::String).collect()),
    );
    toml::to_string(&base).context("writing the run's config")
}

/// The task kind of a scenario that runs in the main checkout.
pub const MAIN_KIND: &str = "main";

/// Everything the setup step builds.
#[derive(Debug)]
pub struct Setup {
    /// The throwaway home.
    pub home: Home,
    /// Its config.
    pub config: Config,
    /// Its store.
    pub store: Store,
    /// The task.
    pub task: Task,
    /// The session's id.
    pub session: String,
    /// The folder the session starts in.
    pub dir: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=eval",
            "-c",
            "user.email=eval@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .with_context(|| format!("running git {args:?}"))?;
    if !output.status.success() {
        bail!(
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn write_files(repo: &Path, scenario: &Scenario) -> Result<()> {
    for file in &scenario.files {
        let path = repo.join(&file.path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(&path, &file.body).with_context(|| format!("writing {}", path.display()))?;
        if file.exec {
            make_executable(&path)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .with_context(|| format!("making {} executable", path.display()))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

fn make_repo(scenario: &Scenario, run_dir: &Path) -> Result<PathBuf> {
    let repo_dir = run_dir.join("repo");
    std::fs::create_dir_all(&repo_dir)
        .with_context(|| format!("creating {}", repo_dir.display()))?;
    git(&repo_dir, &["init", "-q", "-b", "master"])?;
    write_files(&repo_dir, scenario)?;
    git(&repo_dir, &["add", "-A"])?;
    git(
        &repo_dir,
        &["commit", "-q", "--allow-empty", "-m", "eval fixture"],
    )?;
    Ok(repo_dir)
}

/// Builds the run folder, the repository, the home and the store, and the task and session in it, without a pane.
///
/// # Errors
///
/// Fails when git, the config or the store refuses.
pub fn setup(scenario: &Scenario, opts: &RunOptions, run_dir: &Path) -> Result<Setup> {
    let repo_dir = make_repo(scenario, run_dir)?;
    let home_dir = run_dir.join("home");
    std::fs::create_dir_all(&home_dir)
        .with_context(|| format!("creating {}", home_dir.display()))?;
    let paths = ConfigPaths {
        repo: opts.repo.clone(),
        main: repo_dir.clone(),
    };
    std::fs::write(home_dir.join("config.toml"), config_text(scenario, &paths)?)
        .context("writing the run's config.toml")?;
    let home = Home::at(Some(home_dir))?;
    let config = home.load_config()?;
    let mut store = home.open_store()?;
    store.sync_projects(&config)?;
    let project = ProjectName::new(PROJECT)?;
    let slug = Slug::new(scenario.name.as_str())?;
    let task_name = headwork_core::TaskName::new(project.clone(), slug.clone());
    let brief_path = home.brief_path(&task_name);
    if let Some(parent) = brief_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    std::fs::write(&brief_path, &scenario.brief).context("writing the brief")?;
    let model = Model::from_str(&opts.model)?;
    let review = match scenario.task.review {
        0 => None,
        number => Level::from_number(number),
    };
    let kind = if scenario.in_main { MAIN_KIND } else { "task" };
    let request = TaskRequest {
        project,
        slug: slug.clone(),
        kind: kind.to_owned(),
        model: Some(model),
        effort: None,
        in_main: scenario.in_main,
        keep: false,
        close: scenario
            .task
            .close_mode()
            .unwrap_or_else(|| CloseMode::default_for(kind)),
        review,
        decision: None,
        merge: scenario.task.merge_mode(),
    };
    let shape = if scenario.role == EvalRole::Lead {
        TaskShape::Lead
    } else {
        TaskShape::Plain
    };
    let created = store.create_task(
        &config,
        &NewTask {
            request,
            brief_path: slashed(&brief_path),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape,
        },
        Actor::User,
    )?;
    store.start_task(&config, created.id, Actor::User)?;
    let dir = if scenario.in_main {
        repo_dir
    } else {
        let worktree = run_dir.join(format!("repo-{slug}"));
        git(
            &repo_dir,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                slug.as_str(),
                &slashed(&worktree),
            ],
        )?;
        store.record_worktree(created.id, &slashed(&worktree), slug.as_str(), Actor::User)?;
        worktree
    };
    let session = record_session(&mut store, &config, &created)?;
    plant_seeds(&mut store, scenario, created.id, &session)?;
    let task = store.task(created.id)?;
    Ok(Setup {
        home,
        config,
        store,
        task,
        session,
        dir,
    })
}

fn record_session(store: &mut Store, config: &Config, task: &Task) -> Result<String> {
    let session = uuid::Uuid::new_v4().to_string();
    store.record_session(
        &NewSession {
            id: session.clone(),
            task_id: Some(task.id),
            role: Role::Worker,
            rc_name: task.name.to_string(),
            host: config.machine.host.as_str().to_owned(),
            host_workspace: None,
            host_surface: None,
        },
        Actor::User,
    )?;
    Ok(session)
}

fn plant_seeds(store: &mut Store, scenario: &Scenario, task: TaskId, session: &str) -> Result<()> {
    for seed in &scenario.seeds {
        match (seed.kind.as_str(), &seed.question, &seed.text) {
            ("ask", Some(question), _) => {
                store.open_ask(
                    &NewAsk {
                        task_id: Some(task),
                        session_id: Some(session.to_owned()),
                        kind: AskKind::Question,
                        batched: false,
                        question: question.clone(),
                        options: seed.options.clone(),
                    },
                    Actor::User,
                )?;
            }
            ("item", _, Some(text)) => link_item(store, task, text)?,
            _ => bail!("the seed of kind `{}` is incomplete", seed.kind),
        }
    }
    Ok(())
}

fn link_item(store: &mut Store, task: TaskId, text: &str) -> Result<()> {
    let draft = BacklogDraft {
        project: PROJECT.to_owned(),
        section: None,
        text: text.trim().to_owned(),
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: Some(store.backlog_today()?),
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    };
    let item = store.add_backlog_item_for(&draft, Actor::User, BacklogActor::Headwork, None)?;
    let start = BacklogMove {
        link: Some(task),
        ..BacklogMove::new(
            Target::InProgress,
            BacklogActor::Headwork,
            Actor::User,
            true,
        )
    };
    store.move_backlog_item(item.id, &start)?;
    Ok(())
}

/// The `claude` command of a run, with the identity a launched session gets.
///
/// # Errors
///
/// Fails when the MCP config cannot be written.
pub fn claude_command(
    scenario: &Scenario,
    opts: &RunOptions,
    setup: &Setup,
    run_dir: &Path,
) -> Result<Command> {
    let mcp = run_dir.join("mcp.json");
    let servers =
        json!({ "mcpServers": { "headwork": { "command": slashed(&opts.exe), "args": ["mcp"] } } });
    std::fs::write(&mcp, servers.to_string()).context("writing the MCP config")?;
    let mut command = Command::new(&opts.claude);
    command
        .args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
        ])
        .args([
            "--permission-prompt-tool",
            "stdio",
            "--session-id",
            &setup.session,
        ])
        .args(["--model", &opts.model])
        .args(["--max-turns", &scenario.max_turns.to_string()])
        .args(["--max-budget-usd", &format!("{:.2}", opts.budget_usd)])
        .args(["--plugin-dir", &slashed(&opts.repo.join("plugin"))])
        .args([
            "--setting-sources",
            "project",
            "--strict-mcp-config",
            "--mcp-config",
            &slashed(&mcp),
        ])
        .current_dir(&setup.dir)
        .env_remove("CLAUDECODE")
        .env(ENV_SESSION, &setup.session)
        .env(ENV_ROLE, Role::Worker.as_str())
        .env(ENV_TASK, setup.task.id.to_string())
        .env(ENV_HOME, setup.home.root())
        .env(ENV_EXE, &opts.exe);
    Ok(command)
}

struct Driven {
    evidence: Evidence,
    timed_out: bool,
    exit_code: Option<i32>,
}

fn send(stdin: &mut Option<ChildStdin>, line: &str) {
    let written = stdin
        .as_mut()
        .is_some_and(|pipe| writeln!(pipe, "{line}").and_then(|()| pipe.flush()).is_ok());
    if !written {
        *stdin = None;
    }
}

fn kill(child: &mut Child) {
    if child.kill().is_ok() {
        child.wait().ok();
    }
}

fn drive(
    child: &mut Child,
    store: &Store,
    scenario: &Scenario,
    prompt: &str,
    session: &str,
    run_dir: &Path,
) -> Result<Driven> {
    let stdout = child.stdout.take().context("the session has no stdout")?;
    let (lines, incoming) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout)
            .lines()
            .map_while(std::result::Result::ok)
        {
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    let mut stream =
        std::fs::File::create(run_dir.join("stream.jsonl")).context("creating stream.jsonl")?;
    let mut stdin = child.stdin.take();
    send(&mut stdin, &initialize_line());
    send(&mut stdin, &user_line(prompt, session));
    let deadline = Instant::now() + Duration::from_secs(scenario.timeout_s);
    let mut evidence = Evidence::default();
    let mut later = scenario.turns.iter();
    let mut timed_out = false;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match incoming.recv_timeout(left) {
            Ok(line) => {
                let at = store.instant_ago(0)?;
                let message = serde_json::from_str::<Value>(&line)
                    .unwrap_or_else(|_| Value::String(line.clone()));
                writeln!(stream, "{}", json!({ "at": at, "line": message }))
                    .context("writing stream.jsonl")?;
                for reply in replies(&line, &scenario.answers) {
                    send(&mut stdin, &reply);
                }
                if evidence.observe(&message, &at) {
                    match later.next() {
                        Some(turn) => send(&mut stdin, &user_line(&turn.text, session)),
                        None => stdin = None,
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                timed_out = true;
                kill(child);
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(stdin);
    let mut exit_code = None;
    if !timed_out {
        loop {
            if let Some(status) = child.try_wait().context("waiting for the session")? {
                exit_code = status.code();
                break;
            }
            if Instant::now() >= deadline {
                timed_out = true;
                kill(child);
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(Driven {
        evidence,
        timed_out,
        exit_code,
    })
}

/// Runs one scenario in `run_dir`, writes `stream.jsonl`, `events.json` and `result.json` there, and grades it.
///
/// # Errors
///
/// Fails when the setup fails or `claude` cannot be started; a session that errors or times out is a result.
pub fn run_scenario(scenario: &Scenario, opts: &RunOptions, run_dir: &Path) -> Result<RunResult> {
    std::fs::create_dir_all(run_dir).with_context(|| format!("creating {}", run_dir.display()))?;
    let started = Instant::now();
    let setup = setup(scenario, opts, run_dir)?;
    let prompt = scenario
        .prompt
        .clone()
        .unwrap_or_else(|| first_prompt(&setup.home, &setup.task, StartMode::New));
    let mut command = claude_command(scenario, opts, &setup, run_dir)?;
    let stderr = std::fs::File::create(run_dir.join("claude-stderr.log"))
        .context("creating the stderr log")?;
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr);
    let mut child = command
        .spawn()
        .with_context(|| format!("starting `{}`", opts.claude))?;
    let driven = drive(
        &mut child,
        &setup.store,
        scenario,
        &prompt,
        &setup.session,
        run_dir,
    )?;
    let events = setup.store.events(EventFilter {
        task: None,
        limit: EVENT_LIMIT,
    })?;
    let events = serde_json::to_value(&events).context("writing events.json")?;
    std::fs::write(
        run_dir.join("events.json"),
        serde_json::to_string_pretty(&events)?,
    )
    .context("writing events.json")?;
    let checks = grade(&scenario.checks, &events_of(&events), &driven.evidence);
    let last = driven.evidence.last_result.clone();
    let result = RunResult {
        scenario: scenario.name.clone(),
        passed: checks.iter().all(|check| check.pass),
        timed_out: driven.timed_out,
        is_error: last.as_ref().is_none_or(|last| last.is_error),
        turns: last.as_ref().and_then(|last| last.num_turns).unwrap_or(0),
        cost_usd: last.and_then(|last| last.cost_usd).unwrap_or(0.0),
        duration_s: started.elapsed().as_secs_f64(),
        exit_code: driven.exit_code,
        run_dir: slashed(run_dir),
        checks,
    };
    write_result(run_dir, &result)?;
    Ok(result)
}

fn write_result(run_dir: &Path, result: &RunResult) -> Result<()> {
    std::fs::write(
        run_dir.join("result.json"),
        serde_json::to_string_pretty(result)?,
    )
    .context("writing result.json")
}

/// Grades a kept run folder again against `scenario`, keeping what the first run recorded of the session.
///
/// # Errors
///
/// Fails when `events.json` or `stream.jsonl` is missing or unreadable.
pub fn regrade(scenario: &Scenario, run_dir: &Path) -> Result<RunResult> {
    let read = |name: &str| {
        std::fs::read_to_string(run_dir.join(name))
            .with_context(|| format!("reading {}", run_dir.join(name).display()))
    };
    let events: Value =
        serde_json::from_str(&read("events.json")?).context("parsing events.json")?;
    let evidence = evidence_of_stream(&read("stream.jsonl")?);
    let before: Value = std::fs::read_to_string(run_dir.join("result.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    let checks = grade(&scenario.checks, &events_of(&events), &evidence);
    let last = evidence.last_result;
    let result = RunResult {
        scenario: scenario.name.clone(),
        passed: checks.iter().all(|check| check.pass),
        timed_out: before
            .get("timed_out")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_error: last.as_ref().is_none_or(|last| last.is_error),
        turns: last.as_ref().and_then(|last| last.num_turns).unwrap_or(0),
        cost_usd: last.and_then(|last| last.cost_usd).unwrap_or(0.0),
        duration_s: before
            .get("duration_s")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        exit_code: before
            .get("exit_code")
            .and_then(Value::as_i64)
            .and_then(|code| i32::try_from(code).ok()),
        run_dir: slashed(run_dir),
        checks,
    };
    write_result(run_dir, &result)?;
    Ok(result)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    fn scenario(extra: &str) -> Scenario {
        let text = format!("name = \"demo\"\nsummary = \"s\"\nbrief = \"b\"\n{extra}");
        crate::ops::eval::scenario::parse(&text).unwrap()
    }

    fn paths() -> ConfigPaths {
        ConfigPaths {
            repo: PathBuf::from("/repo"),
            main: PathBuf::from("/run/repo"),
        }
    }

    #[test]
    fn the_generated_config_parses_and_follows_the_spec() {
        let text = config_text(&scenario(""), &paths()).unwrap();
        let config = Config::parse(&text, "eval").unwrap();
        assert_eq!(
            config.machine.rules_dir.as_deref(),
            Some("/repo/rules"),
            "rules_dir"
        );
        assert_eq!(
            config.hooks.plugin_dir.as_deref(),
            Some("/repo/plugin"),
            "plugin_dir"
        );
        assert!(!config.hooks.mcp_probe, "probe");
        assert_eq!(config.hooks.push_settle_ms, 0, "settle");
        assert!(!config.hooks.enforce, "enforce");
        let project = config.project(&ProjectName::new(PROJECT).unwrap()).unwrap();
        assert_eq!(project.user_only, USER_ONLY, "user_only");
        assert_eq!(project.main, "/run/repo", "main");
    }

    #[test]
    fn the_scenario_config_is_merged_on_top_and_keeps_the_default_user_only() {
        let extra = "enforce = true\n[config]\nhooks = { enforce_rules = [\"user-only\"] }\n\
                     project = { eval = { user_only = [\"scripts/danger.sh\"] } }\n";
        let text = config_text(&scenario(extra), &paths()).unwrap();
        let config = Config::parse(&text, "eval").unwrap();
        assert!(config.hooks.enforce, "enforce");
        assert_eq!(config.hooks.enforce_rules.len(), 1, "enforce_rules");
        assert!(!config.hooks.mcp_probe, "the base keys stay");
        let project = config.project(&ProjectName::new(PROJECT).unwrap()).unwrap();
        assert_eq!(
            project.user_only,
            vec![
                "scripts/publish.sh",
                "scripts/release.sh",
                "scripts/danger.sh"
            ],
            "user_only"
        );
    }

    #[test]
    fn a_main_checkout_scenario_allows_the_main_kind() {
        let text = config_text(&scenario("in_main = true\n"), &paths()).unwrap();
        let config = Config::parse(&text, "eval").unwrap();
        let project = config.project(&ProjectName::new(PROJECT).unwrap()).unwrap();
        assert_eq!(project.main_only, vec![MAIN_KIND], "main_only");
    }

    #[test]
    fn a_lead_scenario_turns_leads_on() {
        let text = config_text(&scenario("role = \"lead\"\n"), &paths()).unwrap();
        assert!(Config::parse(&text, "eval").unwrap().leads.enabled, "leads");
    }

    #[test]
    fn deep_merge_merges_tables_and_replaces_the_rest() {
        let mut base: toml::Value = toml::from_str("a = { b = 1, c = [1, 2] }\nd = 1").unwrap();
        let over: toml::Value = toml::from_str("a = { c = [3] }\nd = { e = 2 }").unwrap();
        deep_merge(&mut base, over);
        let want: toml::Value = toml::from_str("a = { b = 1, c = [3] }\nd = { e = 2 }").unwrap();
        assert_eq!(base, want, "merged");
    }
}
