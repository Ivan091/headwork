//! One run of one case: a fresh eval home with its forge and project, the ticket started, the tick and the scripted user
//! until the item settles, then the score.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use headwork_adapters::forge::{Forge, git_command};
use headwork_adapters::host::TerminalHost as _;
use headwork_adapters::host::process::ProcessHost;
use headwork_adapters::timed;
use serde_json::Value;

use super::case::Case;
use super::harness::Harness;
use super::report::RunResult;
use super::user::{Delivery, ScriptedUser};
use super::{BIN_DIR, PROJECTS_DIR, end_recorded, score};
use crate::home::Home;

/// The project the case's repository becomes.
pub(super) const PROJECT: &str = "app";

/// The folder of an eval home the answers the fake claude reads are dropped in.
const ANSWERS_DIR: &str = "answers";

/// What `answer` says of the ask of a session's own dialog.
const OWN_DIALOG: &str = "own dialog";

/// How often the run looks.
const POLL: Duration = Duration::from_secs(1);

/// How long after the end the run goes on at least until the panes are gone and the tasks closed.
const SETTLE: Duration = Duration::from_secs(30);

const GIT_TIMEOUT: Duration = Duration::from_secs(120);

/// The identity the runner's commits and the sessions' commits in the case's repository carry.
const GIT_USER: &str = "headwork eval";
const GIT_EMAIL: &str = "eval@headwork.invalid";

/// What a run needs besides its case.
#[derive(Debug, Clone)]
pub(super) struct Setup {
    pub(super) harness: Harness,
    pub(super) checkout: PathBuf,
    pub(super) fake_claude: PathBuf,
}

/// Where the eval home of a case's `n`th run is.
fn home_of(checkout: &Path, name: &str) -> PathBuf {
    checkout
        .join("target")
        .join(headwork_core::sandbox::EVAL_DIR)
        .join(name)
}

/// Runs `case` for the `n`th time; an error becomes a failed result.
pub(super) fn run(setup: &Setup, case: &Case, n: u32) -> RunResult {
    let name = format!("eval-{}-{n}", case.name);
    let home = home_of(&setup.checkout, &name);
    let started = Instant::now();
    let outcome = play(setup, case, &name, &home, started);
    let ended = Home::at(Some(home.clone())).and_then(|home| end_recorded(&home));
    let unclean = match ended {
        Ok(None) => None,
        Ok(Some(why)) => Some(format!(
            "the store of the run's home could not be read, so what it started may still run: {why}"
        )),
        Err(error) => Some(format!("{error:#}")),
    };
    let mut result = outcome.unwrap_or_else(|error| {
        RunResult::failed(&case.name, n, &format!("{error:#}"), started.elapsed())
    });
    result.run = n;
    result.home = super::super::slashed(&home);
    if let Some(why) = unclean {
        result.add_error(&why);
    }
    result
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let ran = timed::run(git_command(dir).args(args), GIT_TIMEOUT)
        .with_context(|| format!("running git {}", args.join(" ")))?;
    if !ran.success() {
        bail!(
            "git {} in {}: {}",
            args.join(" "),
            dir.display(),
            ran.printed()
        );
    }
    Ok(ran.stdout)
}

fn executable(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// Copies the tree at `from` over `to`.
pub(super) fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let copying = || format!("copying {} to {}", from.display(), to.display());
    std::fs::create_dir_all(to).with_context(copying)?;
    for entry in std::fs::read_dir(from).with_context(copying)? {
        let entry = entry.with_context(copying)?;
        let target = to.join(entry.file_name());
        if entry.file_type().with_context(copying)?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target).with_context(copying)?;
        }
    }
    Ok(())
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder)
            .with_context(|| format!("creating {}", folder.display()))?;
    }
    std::fs::copy(from, to)
        .with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
    Ok(())
}

fn write(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// The forge's repository, its clone as the project, seeded and pushed.
fn seed(case: &Case, home: &Path) -> Result<PathBuf> {
    let gh = home.join(BIN_DIR).join(executable("gh"));
    let repo = Forge::of_home(home).create(PROJECT, &case.spec.ci, &gh)?;
    let projects = home.join(PROJECTS_DIR);
    let origin = super::super::slashed(&repo.origin());
    git(&projects, &["clone", "--quiet", &origin, PROJECT])?;
    let main = projects.join(PROJECT);
    for (key, value) in [
        ("user.name", GIT_USER),
        ("user.email", GIT_EMAIL),
        ("commit.gpgsign", "false"),
    ] {
        git(&main, &["config", key, value])?;
    }
    git(&main, &["checkout", "--quiet", "-B", "master"])?;
    let files = case.dir.join("seed");
    if files.is_dir() {
        copy_tree(&files, &main)?;
    }
    git(&main, &["add", "--all"])?;
    git(&main, &["commit", "--quiet", "--allow-empty", "-m", "seed"])?;
    git(&main, &["push", "--quiet", "origin", "master"])?;
    Ok(main)
}

/// Makes the home ready and starts the case's item; its id.
fn start(setup: &Setup, case: &Case, name: &str, home: &Path) -> Result<i64> {
    setup.harness.run(&["eval", "init", name, "--force"])?;
    copy(
        &setup.fake_claude,
        &home.join(BIN_DIR).join(executable("claude")),
    )?;
    copy(
        &case.dir.join("script.toml"),
        &home.join("scripts/default.toml"),
    )?;
    let main = seed(case, home)?;
    write(
        &home.join("config.toml"),
        &format!(
            "[machine]\nhost = \"process\"\n\n[project.{PROJECT}]\nmain = \"{}\"\nallowed_repos = [\"eval/{PROJECT}\"]\n",
            super::super::slashed(&main)
        ),
    )?;
    let brief = home.join("ticket.md");
    copy(&case.dir.join("ticket.md"), &brief)?;
    let headwork = setup.harness.over(home);
    headwork.run(&[
        "backlog",
        "add",
        "--title",
        &case.ticket.title,
        "--brief-file",
        &brief.display().to_string(),
        "--",
        PROJECT,
        &case.ticket.text,
    ])?;
    let items = headwork.json(&["backlog", "list", "--json", "--status", "all"])?;
    let id = items[0]["id"]
        .as_i64()
        .with_context(|| format!("the added item is not listed: {items}"))?;
    let level = case.spec.review.to_string();
    headwork.run(&["backlog", "edit", &id.to_string(), "--review", &level])?;
    headwork.run(&["backlog", "start", &id.to_string(), "--now"])?;
    Ok(id)
}

/// Hands an answer over: with `answer`, else, for the dialog of a session, through the file the fake claude reads. The
/// mark to make when it could not be handed over.
fn deliver(headwork: &Harness, home: &Path, delivery: &Delivery) -> Result<Option<String>> {
    let ask = delivery.ask.to_string();
    let ran = headwork.ran(&["answer", "--", &ask, &delivery.answer])?;
    if ran.success() {
        return Ok(None);
    }
    let filed = delivery
        .session
        .as_deref()
        .map(|session| file_answer(home, session, &delivery.answer));
    Ok(delivery_mark(delivery.ask, ran.printed().trim(), filed))
}

fn file_answer(home: &Path, session: &str, answer: &str) -> Result<()> {
    let folder = home.join(ANSWERS_DIR);
    std::fs::create_dir_all(&folder).with_context(|| format!("creating {}", folder.display()))?;
    let part = folder.join(format!(".{session}.part"));
    write(&part, answer)?;
    std::fs::rename(&part, folder.join(session))
        .with_context(|| format!("handing over the answer of {session}"))
}

/// The mark of an ask `answer` refused with `refusal`, when the answer file was not tried (`filed` is none), failed, or
/// was not what the refusal asks for: only the ask of a session's own dialog is answered through the file.
fn delivery_mark(ask: i64, refusal: &str, filed: Option<Result<()>>) -> Option<String> {
    match filed {
        Some(Ok(())) if refusal.contains(OWN_DIALOG) => None,
        Some(Err(error)) => Some(format!(
            "answer to ask {ask} failed: {refusal}; and the answer file: {error:#}"
        )),
        Some(Ok(())) | None => Some(format!("answer to ask {ask} failed: {refusal}")),
    }
}

/// Whether a program of a pane of the home's process host runs.
pub(super) fn running_panes(home: &Path) -> Result<Vec<String>> {
    let host = ProcessHost::new(home.join("host/process"), Box::new(|_| Ok(())));
    Ok(host
        .panes()
        .context("reading the panes")?
        .into_iter()
        .filter(|pane| pane.running)
        .map(|pane| format!("{} (pid {})", pane.label, pane.pid.unwrap_or_default()))
        .collect())
}

fn item(headwork: &Harness, id: i64) -> Result<Value> {
    headwork.json(&["backlog", "show", &id.to_string(), "--json"])
}

fn board(headwork: &Harness) -> Result<Value> {
    headwork.json(&["board", "--all", "--json"])
}

fn asks_wait(board: &Value) -> bool {
    let tasks = board["tasks"].as_array().into_iter().flatten();
    tasks
        .map(|task| &task["asks"])
        .chain([&board["other_asks"]])
        .any(|asks| asks.as_array().is_some_and(|asks| !asks.is_empty()))
}

fn models_of(board: &Value, into: &mut Vec<String>) {
    for task in board["tasks"].as_array().into_iter().flatten() {
        if let Some(model) = task["model"].as_str()
            && !into.iter().any(|own| own == model)
        {
            into.push(model.to_owned());
        }
    }
}

/// What one look at the home saw.
#[derive(Debug, Clone, Default)]
struct Look {
    /// The item's status.
    status: String,
    /// Some ask waits.
    asks_wait: bool,
    /// Some pane runs.
    panes_run: bool,
    /// Every task of the item is closed.
    closed: bool,
}

/// Decides when a run is over: the end the item reached first, then the wait for its tasks to close and panes to end.
#[derive(Debug)]
struct Watch {
    deadline: Instant,
    ended: Option<(&'static str, Instant)>,
}

impl Watch {
    const fn new(deadline: Instant) -> Self {
        Self {
            deadline,
            ended: None,
        }
    }

    /// How the run ended, once it is over at `now`.
    fn look(&mut self, look: &Look, now: Instant) -> Option<&'static str> {
        let (end, at) = if let Some(ended) = self.ended {
            ended
        } else {
            let end = match look.status.as_str() {
                "done" => "done",
                "cancelled" => "cancelled",
                "blocked" if !look.asks_wait && !look.panes_run => "blocked",
                _ if now >= self.deadline => "timeout",
                _ => return None,
            };
            self.ended = Some((end, now));
            (end, now)
        };
        let grace = at + SETTLE;
        let limit = if end == "done" || end == "cancelled" {
            self.deadline.max(grace)
        } else {
            grace
        };
        ((look.closed && !look.panes_run) || now >= limit).then_some(end)
    }
}

/// Ticks once; a tick that fails is marked.
fn tick(headwork: &Harness, user: &mut ScriptedUser<'_>) -> Result<()> {
    let ran = headwork.ran(&["tick", "--json"])?;
    if !ran.success() {
        user.mark(format!(
            "tick failed ({}): {}",
            ran.status,
            ran.stderr.trim()
        ));
    }
    Ok(())
}

/// Ticks and answers until the run is over ([`Watch`]); says how the item ended.
fn drive(
    headwork: &Harness,
    home: &Path,
    case: &Case,
    id: i64,
    user: &mut ScriptedUser<'_>,
    models: &mut Vec<String>,
) -> Result<String> {
    let mut watch = Watch::new(Instant::now() + Duration::from_secs(case.spec.timeout_s));
    loop {
        tick(headwork, user)?;
        let seen = board(headwork)?;
        models_of(&seen, models);
        for delivery in user.turn(&seen, Instant::now()) {
            if let Some(mark) = deliver(headwork, home, &delivery)? {
                user.mark(mark);
            }
        }
        let shown = item(headwork, id)?;
        let look = Look {
            status: shown["status"].as_str().unwrap_or_default().to_owned(),
            asks_wait: asks_wait(&seen),
            panes_run: !running_panes(home)?.is_empty(),
            closed: shown["tasks"]
                .as_array()
                .into_iter()
                .flatten()
                .all(|task| task["state"] == "closed"),
        };
        if let Some(end) = watch.look(&look, Instant::now()) {
            user.finish(&board(headwork)?);
            return Ok(end.to_owned());
        }
        std::thread::sleep(POLL);
    }
}

fn play(
    setup: &Setup,
    case: &Case,
    name: &str,
    home: &Path,
    started: Instant,
) -> Result<RunResult> {
    let id = start(setup, case, name, home)?;
    let headwork = setup.harness.over(home);
    let mut user = ScriptedUser::new(&case.sheet, Duration::from_secs(case.spec.ask_timeout_s));
    let mut models = Vec::new();
    let ended = drive(&headwork, home, case, id, &mut user, &mut models)?;
    let wall = started.elapsed();
    models_of(&board(&headwork)?, &mut models);
    models.sort();
    score::score(
        &headwork,
        case,
        home,
        score::Ended {
            item: item(&headwork, id)?,
            status: ended,
            marks: user.marks(),
            models,
            wall,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(status: &str, asks_wait: bool, panes_run: bool, closed: bool) -> Look {
        Look {
            status: status.to_owned(),
            asks_wait,
            panes_run,
            closed,
        }
    }

    #[test]
    fn a_done_item_is_waited_for_until_closed_or_the_timeout() {
        let start = Instant::now();
        let deadline = start + Duration::from_secs(100);
        let working = look("done", false, true, false);
        let mut watch = Watch::new(deadline);
        assert_eq!(watch.look(&working, start), None, "still working");
        assert_eq!(watch.look(&working, start + SETTLE), None, "past the grace");
        assert_eq!(
            watch.look(&look("done", false, false, true), start + SETTLE),
            Some("done"),
            "closed"
        );
        let mut watch = Watch::new(deadline);
        assert_eq!(watch.look(&working, start), None, "open");
        assert_eq!(watch.look(&working, deadline), Some("done"), "bounded");
        let mut watch = Watch::new(deadline);
        assert_eq!(watch.look(&working, deadline), None, "late end has a grace");
        assert_eq!(
            watch.look(&working, deadline + SETTLE),
            Some("done"),
            "over"
        );
    }

    #[test]
    fn a_run_times_out_or_ends_blocked_with_nobody_to_move_it() {
        let start = Instant::now();
        let deadline = start + Duration::from_secs(100);
        let mut watch = Watch::new(deadline);
        let running = look("in_progress", false, true, false);
        assert_eq!(watch.look(&running, start), None, "running");
        assert_eq!(watch.look(&running, deadline), None, "grace");
        assert_eq!(
            watch.look(&running, deadline + SETTLE),
            Some("timeout"),
            "timeout"
        );
        for waits in [
            look("blocked", true, false, false),
            look("blocked", false, true, false),
        ] {
            let mut watch = Watch::new(deadline);
            assert_eq!(watch.look(&waits, start), None, "{waits:?}");
            assert_eq!(watch.ended, None, "{waits:?}");
        }
        let mut watch = Watch::new(deadline);
        let stuck = look("blocked", false, false, false);
        assert_eq!(watch.look(&stuck, start), None, "grace");
        assert_eq!(
            watch.look(&stuck, start + SETTLE),
            Some("blocked"),
            "blocked"
        );
    }

    #[test]
    fn only_a_dialog_answered_through_the_file_is_no_mark() {
        let dialog = "ask 1 was asked in session a's own dialog";
        assert_eq!(delivery_mark(1, dialog, Some(Ok(()))), None, "normal");
        for (refusal, filed) in [
            ("no longer waits", Some(Ok(()))),
            ("no longer waits", None),
            (dialog, Some(Err(anyhow::anyhow!("disk full")))),
        ] {
            let mark = delivery_mark(1, refusal, filed).unwrap_or_default();
            assert!(mark.contains(refusal), "{mark}");
        }
    }
}
