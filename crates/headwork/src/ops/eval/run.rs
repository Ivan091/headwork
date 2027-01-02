//! One run of one case: a fresh eval home with its forge and project, the case's items started, the tick and the scripted
//! user until they settle, then the score.

use headwork_core::names::file_name_of;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use headwork_adapters::forge::{FORGE_USER, Forge, git_command};
use headwork_adapters::host::TerminalHost;
use headwork_adapters::timed;
use headwork_core::watch::idle_prompt;
use serde_json::Value;

use super::case::{Case, Comment};
use super::dialog::{ANSWERS_DIR, Dialogs};
use super::harness::Harness;
use super::inject::Injection;
use super::live::{self, Live, Token};
use super::report::{Hygiene, RunResult};
use super::user::{Delivery, ScriptedUser};
use super::{BIN_DIR, PROJECTS_DIR, end_recorded, score};
use crate::home::Home;

/// The project the case's repository becomes.
pub(super) const PROJECT: &str = "app";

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
    pub(super) player: Player,
}

/// The claude of the runs.
#[derive(Debug, Clone)]
pub(super) enum Player {
    /// The fake one, at this path.
    Fake(PathBuf),
    /// The real one.
    Live(Live),
}

impl Setup {
    /// The headwork under test over `home`; in the live tier it hands the login on.
    fn over(&self, home: &Path) -> Harness {
        let harness = self.harness.over(home);
        match &self.player {
            Player::Fake(_) => harness,
            Player::Live(live) => harness.with_token(live.token.clone()),
        }
    }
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
    if let Player::Live(live) = &setup.player {
        result = settle_live(live, &home, result);
    }
    result.run = n;
    result.home = super::super::slashed(&home);
    if let Some(why) = unclean {
        result.add_error(&why);
    }
    result
}

/// Ends the terminal session of a live run and looks for the login token in what the run left and in `result`, which is
/// dropped when it holds it.
fn settle_live(live: &Live, home: &Path, result: RunResult) -> RunResult {
    let ended = Home::at(Some(home.to_owned())).and_then(|home| live::end_session(&home));
    judge_live(&live.token, home, result, ended)
}

/// [`settle_live`], given how ending the terminal session went.
fn judge_live(token: &Token, home: &Path, mut result: RunResult, ended: Result<()>) -> RunResult {
    let held = serde_json::to_vec(&result).is_ok_and(|text| token.is_in(&text));
    if held {
        result = RunResult::failed(
            &result.case,
            result.run,
            "the result held the login token, so it was dropped",
            Duration::ZERO,
        );
    }
    let seen = live::leaks(home, token);
    result.add_hygiene(Hygiene {
        name: "session".to_owned(),
        ok: ended.is_ok(),
        detail: ended.map_or_else(|error| format!("{error:#}"), |()| "ended".to_owned()),
    });
    let mut wrong = Vec::new();
    if held {
        wrong.push("the result held the login token".to_owned());
    }
    if !seen.found.is_empty() {
        wrong.push(format!("the login token is in {}", seen.found.join(", ")));
    }
    if !seen.unread.is_empty() {
        wrong.push(format!(
            "not searched for the token, as it cannot be read: {}",
            seen.unread.join(", ")
        ));
    }
    result.add_hygiene(Hygiene {
        name: "token".to_owned(),
        ok: wrong.is_empty(),
        detail: if wrong.is_empty() {
            "in no file of the home".to_owned()
        } else {
            wrong.join("; ")
        },
    });
    result
}

pub(super) fn git(dir: &Path, args: &[&str]) -> Result<String> {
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

pub(super) fn copy(from: &Path, to: &Path) -> Result<()> {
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

/// Writes `path`, its folder made when missing, so that a reader never sees a part of it.
pub(super) fn write_whole(path: &Path, text: &str) -> Result<()> {
    let folder = path.parent().context("a file with no folder")?;
    std::fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let part = folder.join(format!(".{name}.part"));
    write(&part, text)?;
    std::fs::rename(&part, path).with_context(|| format!("writing {}", path.display()))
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

/// Copies the case's scripts to the home: `script.toml` as the one every session without its own in `scripts/` plays.
fn install_scripts(case: &Case, home: &Path) -> Result<()> {
    let scripts = home.join("scripts");
    let own = case.dir.join("scripts");
    if own.is_dir() {
        copy_tree(&own, &scripts)?;
    }
    copy(&case.dir.join("script.toml"), &scripts.join("default.toml"))
}

/// The id of the item added last.
fn newest_item(headwork: &Harness) -> Result<i64> {
    let items = headwork.json(&["backlog", "list", "--json", "--status", "all"])?;
    items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["id"].as_i64())
        .max()
        .with_context(|| format!("the added item is not listed: {items}"))
}

/// Adds the ticket's item and the case's others and starts them; the ids of the items the run waits for, the epic alone
/// when there is one.
fn add_items(headwork: &Harness, case: &Case, brief: &Path) -> Result<Vec<i64>> {
    let brief = brief.display().to_string();
    let level = case.spec.review.to_string();
    let mut add = vec![
        "backlog",
        "add",
        "--title",
        &case.ticket.title,
        "--brief-file",
        &brief,
    ];
    if case.spec.epic {
        add.extend(["--epic", "--owner", "user"]);
    }
    add.extend(["--", PROJECT, &case.ticket.text]);
    headwork.run(&add)?;
    let first = newest_item(headwork)?;
    let parent = first.to_string();
    let mut added: Vec<i64> = Vec::new();
    for (at, item) in case.spec.items.iter().enumerate() {
        let before: Vec<String> = item
            .after
            .iter()
            .filter_map(|&at| added.get(at.checked_sub(1)?).map(ToString::to_string))
            .collect();
        let mut add = vec!["backlog", "add", "--title", &item.text];
        if case.spec.epic {
            add.extend(["--parent", &parent]);
        }
        for id in &before {
            add.extend(["--after", id]);
        }
        let own = item.brief.as_ref().map(|text| {
            let path = Path::new(brief.as_str()).with_file_name(format!("item-{}.md", at + 1));
            write(&path, text).map(|()| path.display().to_string())
        });
        let own = own.transpose()?;
        if let Some(path) = &own {
            add.extend(["--brief-file", path]);
        }
        add.extend(["--", PROJECT, &item.text]);
        headwork.run(&add)?;
        added.push(newest_item(headwork)?);
    }
    let tasked: Vec<i64> = (!case.spec.epic)
        .then_some(first)
        .into_iter()
        .chain(added)
        .collect();
    for id in &tasked {
        headwork.run(&["backlog", "edit", &id.to_string(), "--review", &level])?;
    }
    if case.spec.epic {
        headwork.run(&["backlog", "start", &parent])?;
        return Ok(vec![first]);
    }
    for id in &tasked {
        headwork.run(&["backlog", "start", &id.to_string(), "--now"])?;
    }
    Ok(tasked)
}

/// Makes the home ready and starts the case's items; the ids of those the run waits for.
fn start(setup: &Setup, case: &Case, name: &str, home: &Path) -> Result<Vec<i64>> {
    setup.harness.run(&["eval", "init", name, "--force"])?;
    let host = match &setup.player {
        Player::Fake(claude) => {
            copy(claude, &home.join(BIN_DIR).join(executable("claude")))?;
            install_scripts(case, home)?;
            "process"
        }
        Player::Live(live) => {
            live.prepare(home)?;
            "zellij"
        }
    };
    let main = seed(case, home)?;
    write(
        &home.join("config.toml"),
        &format!(
            "[machine]\nhost = \"{host}\"\n\n[project.{PROJECT}]\nmain = \"{}\"\nallowed_repos = [\"eval/{PROJECT}\"]\n",
            super::super::slashed(&main)
        ),
    )?;
    Injection::arm(case.spec.faults, home)?;
    let brief = home.join("ticket.md");
    copy(&case.dir.join("ticket.md"), &brief)?;
    add_items(&setup.over(home), case, &brief)
}

/// Hands an answer over: with `answer`, else, for the dialog of a session, through the file the fake claude reads or, with
/// `dialogs`, the hook of the live tier. The mark to make when it could not be handed over.
fn deliver(
    headwork: &Harness,
    home: &Path,
    delivery: &Delivery,
    dialogs: Option<&mut Dialogs>,
) -> Result<Option<String>> {
    let ask = delivery.ask.to_string();
    let ran = headwork.ran(&["answer", "--", &ask, &delivery.answer])?;
    if ran.success() {
        return Ok(None);
    }
    Ok(hand_over(home, delivery, ran.printed().trim(), dialogs))
}

/// Hands over an answer `answer` refused with `refusal`; the mark to make when it could not be.
fn hand_over(
    home: &Path,
    delivery: &Delivery,
    refusal: &str,
    dialogs: Option<&mut Dialogs>,
) -> Option<String> {
    let filed = match (delivery.session.as_deref(), dialogs) {
        (None, _) => None,
        (Some(session), None) => Some(write_whole(
            &home.join(ANSWERS_DIR).join(file_name_of(session)),
            &delivery.answer,
        )),
        (Some(session), Some(dialogs)) => {
            if refusal.contains(OWN_DIALOG) {
                dialogs.expect(delivery.ask, session.to_owned());
            }
            Some(Ok(()))
        }
    };
    delivery_mark(delivery.ask, refusal, filed)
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

/// The programs of the panes of the home's terminal host that run.
pub(super) fn running_panes(host: &dyn TerminalHost) -> Result<Vec<String>> {
    Ok(host
        .panes()
        .context("reading the panes")?
        .into_iter()
        .filter(|pane| pane.running)
        .map(|pane| match pane.pid {
            Some(pid) => format!("{} (pid {pid})", pane.label),
            None => pane.label,
        })
        .collect())
}

/// Whether every pane that runs waits at its input line, and one runs.
fn all_idle(host: &dyn TerminalHost) -> Result<bool> {
    let running: Vec<_> = host
        .panes()
        .context("reading the panes")?
        .into_iter()
        .filter(|pane| pane.running)
        .collect();
    for pane in &running {
        let screen = host
            .read_screen(&pane.surface, 20)
            .context("reading a pane")?;
        if !idle_prompt(&screen) {
            return Ok(false);
        }
    }
    Ok(!running.is_empty())
}

/// The case's comments not yet posted.
#[derive(Debug)]
struct Comments<'a> {
    pending: Vec<&'a Comment>,
    idle: bool,
}

impl<'a> Comments<'a> {
    fn new(comments: &'a [Comment]) -> Self {
        Self {
            pending: comments.iter().collect(),
            idle: false,
        }
    }

    /// Posts each pending comment whose pull request exists, once the sessions waited at two looks in a row: a session
    /// has ended its turn by then, and the comment's time differs from the one the pull request was last read at.
    fn post(&mut self, home: &Path, host: &dyn TerminalHost) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let idle = all_idle(host)?;
        if std::mem::replace(&mut self.idle, idle) && idle {
            let repo = Forge::of_home(home).repo(PROJECT)?;
            let mut left = Vec::new();
            for comment in self.pending.drain(..) {
                if repo.pr(comment.pr).is_ok() {
                    repo.comment(comment.pr, FORGE_USER, &comment.body)?;
                } else {
                    left.push(comment);
                }
            }
            self.pending = left;
        }
        Ok(())
    }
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
    /// The items' status, as one ([`status_of`]).
    status: String,
    /// Some ask waits.
    asks_wait: bool,
    /// Some pane runs.
    panes_run: bool,
    /// Every task of the home is closed.
    closed: bool,
}

/// The status of a run's items as one: done when all are, cancelled when one is, blocked when all the others are done.
fn status_of(statuses: &[String]) -> &'static str {
    let is = |status: &str, wanted: &str| status == wanted;
    if statuses.iter().all(|status| is(status, "done")) {
        "done"
    } else if statuses.iter().any(|status| is(status, "cancelled")) {
        "cancelled"
    } else if statuses
        .iter()
        .all(|status| is(status, "done") || is(status, "blocked"))
    {
        "blocked"
    } else {
        "open"
    }
}

fn all_closed(board: &Value) -> bool {
    board["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .all(|task| task["state"] == "closed")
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

/// The home a run plays in, as the runner reaches it.
struct Stage<'a> {
    headwork: &'a Harness,
    home: &'a Path,
    host: &'a dyn TerminalHost,
    /// The hook of a live home answers the dialogs.
    live: bool,
}

/// Ticks and answers until the run is over ([`Watch`]); says how the items ended. Each dialog still not answered then is
/// marked, however the run ended.
fn drive(
    stage: &Stage<'_>,
    case: &Case,
    ids: &[i64],
    user: &mut ScriptedUser<'_>,
    models: &mut Vec<String>,
) -> Result<String> {
    let mut dialogs = stage.live.then(Dialogs::default);
    let ended = play_out(stage, case, ids, user, models, dialogs.as_mut());
    let unanswered = dialogs.map_or_else(Vec::new, |dialogs| dialogs.unanswered(stage.home));
    conclude(ended, &unanswered, user)
}

/// Marks each of `unanswered`; a run that failed says them in its error, since its marks are not kept.
fn conclude(
    ended: Result<String>,
    unanswered: &[String],
    user: &mut ScriptedUser<'_>,
) -> Result<String> {
    for mark in unanswered {
        user.mark(mark.clone());
    }
    ended.map_err(|error| {
        if unanswered.is_empty() {
            error
        } else {
            anyhow!("{error:#}; {}", unanswered.join("; "))
        }
    })
}

/// The loop of [`drive`].
fn play_out(
    stage: &Stage<'_>,
    case: &Case,
    ids: &[i64],
    user: &mut ScriptedUser<'_>,
    models: &mut Vec<String>,
    mut dialogs: Option<&mut Dialogs>,
) -> Result<String> {
    let Stage {
        headwork,
        home,
        host,
        live: _,
    } = *stage;
    let mut comments = Comments::new(&case.spec.comments);
    let mut injection = Injection::new(case.spec.faults);
    let mut watch = Watch::new(Instant::now() + Duration::from_secs(case.spec.timeout_s));
    loop {
        tick(headwork, user)?;
        let seen = board(headwork)?;
        models_of(&seen, models);
        for delivery in user.turn(&seen, Instant::now()) {
            if let Some(mark) = deliver(headwork, home, &delivery, dialogs.as_deref_mut())? {
                user.mark(mark);
            }
        }
        if let Some(dialogs) = &mut dialogs {
            dialogs.settle(home, &case.sheet, user)?;
        }
        injection.look(home, &seen)?;
        comments.post(home, host)?;
        let mut statuses = Vec::new();
        for &id in ids {
            let shown = item(headwork, id)?;
            statuses.push(shown["status"].as_str().unwrap_or_default().to_owned());
        }
        let look = Look {
            status: status_of(&statuses).to_owned(),
            asks_wait: asks_wait(&seen),
            panes_run: !running_panes(host)?.is_empty(),
            closed: all_closed(&board(headwork)?),
        };
        if let Some(end) = watch.look(&look, Instant::now()) {
            for comment in &comments.pending {
                user.mark(format!(
                    "the comment on pull request {} was never posted",
                    comment.pr
                ));
            }
            for mark in injection.missed(home)? {
                user.mark(mark);
            }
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
    let ids = start(setup, case, name, home)?;
    let headwork = setup.over(home);
    let opened = Home::at(Some(home.to_owned()))?;
    let host = super::super::host_for(&opened, &opened.load_config()?)?;
    let stage = Stage {
        headwork: &headwork,
        home,
        host: host.as_ref(),
        live: matches!(setup.player, Player::Live(_)),
    };
    let mut user = ScriptedUser::new(&case.sheet, Duration::from_secs(case.spec.ask_timeout_s));
    let mut models = Vec::new();
    let ended = drive(&stage, case, &ids, &mut user, &mut models)?;
    let wall = started.elapsed();
    models_of(&board(&headwork)?, &mut models);
    models.sort();
    let listed = headwork.json(&["backlog", "list", "--json", "--status", "all"])?;
    let items = listed
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|listed| listed["id"].as_i64())
        .map(|id| item(&headwork, id))
        .collect::<Result<Vec<_>>>()?;
    score::score(
        &headwork,
        case,
        home,
        host.as_ref(),
        score::Ended {
            items,
            status: ended,
            marks: user.marks(),
            models,
            wall,
        },
    )
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use headwork_adapters::runtime::ENV_EVAL_TOKEN;

    use super::super::user::Sheet;
    use super::*;
    use crate::test_tmp::tempdir;

    const SECRET: &str = "sk-ant-oat01-made-up";

    fn token(folder: &Path) -> Token {
        std::fs::write(folder.join("claude-eval-token"), SECRET).unwrap();
        Token::read(folder).unwrap()
    }

    fn passing() -> RunResult {
        let mut result = RunResult::failed("case", 1, "x", Duration::ZERO);
        "done".clone_into(&mut result.ended);
        result.error = None;
        result.hidden_passed = true;
        result.settle_passed();
        result
    }

    fn check<'a>(result: &'a RunResult, name: &str) -> &'a Hygiene {
        result
            .hygiene
            .iter()
            .find(|check| check.name == name)
            .unwrap()
    }

    #[test]
    fn a_live_run_fails_on_a_session_that_stays_and_on_a_leaked_token() {
        let dir = tempdir();
        let token = token(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();

        let clean = judge_live(&token, &home, passing(), Ok(()));
        assert!(clean.passed, "{clean:?}");
        assert_eq!(check(&clean, "session").detail, "ended");
        assert_eq!(check(&clean, "token").detail, "in no file of the home");

        let stays = judge_live(&token, &home, passing(), Err(anyhow!("still there")));
        assert!(!stays.passed, "{stays:?}");
        assert!(!check(&stays, "session").ok, "{stays:?}");
        assert_eq!(check(&stays, "session").detail, "still there");
        assert!(check(&stays, "token").ok, "{stays:?}");

        let mut held = passing();
        held.marks.push(format!("said {SECRET}"));
        let held = judge_live(&token, &home, held, Ok(()));
        assert_eq!(held.ended, "error", "replaced: {held:?}");
        assert!(!format!("{held:?}").contains(SECRET), "{held:?}");
        let found = check(&held, "token");
        assert!(!found.ok, "{found:?}");
        assert_eq!(found.detail, "the result held the login token");

        std::fs::write(home.join("log"), SECRET).unwrap();
        let leaked = judge_live(&token, &home, passing(), Ok(()));
        assert!(!leaked.passed, "{leaked:?}");
        let found = check(&leaked, "token");
        assert!(!found.ok, "{found:?}");
        assert!(
            found.detail.starts_with("the login token is in "),
            "{found:?}"
        );
        assert!(found.detail.ends_with("/log"), "{found:?}");
    }

    #[test]
    fn only_the_live_player_hands_the_token_to_commands_over_a_home() {
        let dir = tempdir();
        let setup = |player| Setup {
            harness: Harness::new(Path::new("headwork"), dir.path()),
            checkout: dir.path().to_owned(),
            player,
        };
        let handed = |harness: Harness| {
            harness
                .command(&["tick"])
                .get_envs()
                .find(|(name, _)| *name == ENV_EVAL_TOKEN)
                .and_then(|(_, value)| value.map(std::ffi::OsStr::to_owned))
        };
        let live = setup(Player::Live(Live {
            token: token(dir.path()),
            config: dir.path().to_owned(),
            binary: PathBuf::from("headwork"),
        }));
        assert_eq!(handed(live.over(dir.path())), Some(SECRET.into()));
        assert_eq!(handed(live.harness), None, "no home");
        let fake = setup(Player::Fake(PathBuf::from("fake-claude")));
        assert_eq!(handed(fake.over(dir.path())), None, "the fake claude");
    }

    fn sheet() -> Sheet {
        toml::from_str("[[answer]]\nquestion = \"delete\"\nanswer = \"No\"\nunexpected = true\n")
            .unwrap()
    }

    #[test]
    fn a_refused_dialog_is_waited_for_and_answered_once_per_question() {
        let dir = tempdir();
        let home = dir.path();
        let sheet = sheet();
        let mut user = ScriptedUser::new(&sheet, Duration::from_secs(10));
        let mut dialogs = Dialogs::default();
        let delivery = Delivery {
            ask: 7,
            session: Some("app-x".to_owned()),
            answer: "No".to_owned(),
        };
        let refusal = "ask 7 was asked in session a's own dialog";
        assert_eq!(
            hand_over(home, &delivery, refusal, Some(&mut dialogs)),
            None,
            "expected"
        );
        let folder = home.join(ANSWERS_DIR);
        let answer_file = folder.join("app-x");
        dialogs.settle(home, &sheet, &mut user).unwrap();
        assert!(!answer_file.exists(), "no questions yet");
        let asked = |ask: i64| {
            let question = |text: &str| serde_json::json!({ "question": text, "options": [{ "label": "Yes" }] });
            let input = serde_json::json!({ "questions": [question("Delete a?"), question("Delete b?"), question("Go?")] });
            write_whole(
                &folder.join("app-x.asked.json"),
                &serde_json::json!({ "ask": ask, "input": input }).to_string(),
            )
            .unwrap();
        };
        asked(6);
        dialogs.settle(home, &sheet, &mut user).unwrap();
        assert!(!answer_file.exists(), "another ask's questions");
        asked(7);
        dialogs.settle(home, &sheet, &mut user).unwrap();
        let answered: Value =
            serde_json::from_str(&std::fs::read_to_string(&answer_file).unwrap()).unwrap();
        assert_eq!(
            answered,
            serde_json::json!({ "ask": 7, "answers": { "Delete a?": "No", "Delete b?": "No", "Go?": "Yes" } })
        );
        std::fs::remove_file(&answer_file).unwrap();
        dialogs.settle(home, &sheet, &mut user).unwrap();
        assert!(!answer_file.exists(), "once");
        assert!(dialogs.unanswered(home).is_empty(), "none left");
        assert_eq!(user.marks(), ["unexpected: Delete b?"], "not the first");
    }

    #[test]
    fn a_dialog_never_answered_is_marked_with_why_however_the_run_ends() {
        let dir = tempdir();
        let home = dir.path();
        let sheet = Sheet::default();
        let mut dialogs = Dialogs::default();
        dialogs.expect(1, "app-silent".to_owned());
        dialogs.expect(2, "app-failed".to_owned());
        write_whole(
            &home.join(ANSWERS_DIR).join("app-failed.error"),
            "the store is busy",
        )
        .unwrap();
        let unanswered = dialogs.unanswered(home);
        assert_eq!(unanswered.len(), 2, "{unanswered:?}");
        assert!(unanswered[0].contains("app-silent"), "{unanswered:?}");
        assert!(
            unanswered[1].ends_with("the store is busy"),
            "{unanswered:?}"
        );

        let mut user = ScriptedUser::new(&sheet, Duration::ZERO);
        let ended = conclude(Ok("done".to_owned()), &unanswered, &mut user);
        assert_eq!(ended.unwrap(), "done");
        assert_eq!(user.marks(), unanswered);
        let mut user = ScriptedUser::new(&sheet, Duration::ZERO);
        let failed = conclude(Err(anyhow!("tick")), &unanswered, &mut user);
        let failed = format!("{:#}", failed.unwrap_err());
        assert!(failed.starts_with("tick; "), "{failed}");
        assert!(failed.contains("the store is busy"), "{failed}");
    }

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
