//! The `gh` of an eval home: the `headwork` program installed as `<home>/bin/gh`.
//!
//! It answers the `pr` and `run view` commands workers call from the home's [`Forge`]. Every other command, flag, field
//! and `--jq` form fails and is noted in a `refused.log` of the forge.

use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Parser, Subcommand};
use headwork_adapters::forge::{Bucket, FORGE_USER, Forge, Method, NewPr, Repo, State, View};
use headwork_core::{ChecksState, Mergeable};
use serde_json::{Value, json};

/// The exit code `gh pr checks` has while a check is pending.
const EXIT_PENDING: u8 = 8;

/// The `--json` fields of a pull request the shim answers.
const PR_FIELDS: [&str; 18] = [
    "number",
    "state",
    "url",
    "title",
    "body",
    "isDraft",
    "createdAt",
    "updatedAt",
    "mergedAt",
    "mergeCommit",
    "headRefName",
    "headRefOid",
    "baseRefName",
    "statusCheckRollup",
    "reviewDecision",
    "mergeable",
    "commits",
    "comments",
];

/// The `--json` fields of a check the shim answers.
const CHECK_FIELDS: [&str; 6] = ["name", "bucket", "state", "link", "workflow", "event"];

/// What the shim does not know, as opposed to what the forge says no to; it is noted for the run's scoring.
#[derive(Debug, thiserror::Error)]
#[error("eval gh shim: unsupported {0}")]
struct Unsupported(String);

#[derive(Debug, Parser)]
#[command(
    name = "gh",
    about = "The gh of an eval home; it knows these commands only"
)]
struct Gh {
    #[command(subcommand)]
    command: Top,
}

#[derive(Debug, Subcommand)]
enum Top {
    #[command(about = "Pull requests of the origin")]
    Pr {
        #[command(subcommand)]
        command: Pr,
    },
    #[command(about = "CI runs, named by their commit")]
    Run {
        #[command(subcommand)]
        command: Runs,
    },
    #[command(hide = true)]
    CiReceive { repository: String },
}

#[derive(Debug, Subcommand)]
enum Runs {
    View {
        id: String,
        #[arg(long)]
        log: bool,
        #[arg(long)]
        log_failed: bool,
    },
}

#[derive(Debug, Subcommand)]
enum Pr {
    Create(Create),
    View {
        target: Option<String>,
        #[command(flatten)]
        format: Format,
    },
    List {
        #[arg(short, long, default_value = "open", value_parser = ["open", "closed", "merged", "all"])]
        state: String,
        #[arg(short = 'H', long)]
        head: Option<String>,
        #[arg(short = 'L', long, default_value_t = 30)]
        limit: usize,
        #[command(flatten)]
        format: Format,
    },
    Checks {
        target: Option<String>,
        #[command(flatten)]
        format: Format,
    },
    Merge(Merge),
    Comment {
        target: Option<String>,
        #[command(flatten)]
        text: Text,
    },
}

#[derive(Debug, Args)]
struct Format {
    #[arg(long, value_delimiter = ',')]
    json: Vec<String>,
    #[arg(short = 'q', long, requires = "json")]
    jq: Option<String>,
}

impl Format {
    /// Fails on a field or a `--jq` form the shim does not answer, whether or not there is anything to list.
    fn check(&self, fields: &[&str]) -> Result<()> {
        if let Some(name) = self
            .json
            .iter()
            .find(|name| !fields.contains(&name.as_str()))
        {
            return Err(Unsupported(format!("JSON field, unknown JSON field: \"{name}\"")).into());
        }
        if let Some(path) = &self.jq {
            steps(path)?;
        }
        Ok(())
    }
}

#[derive(Debug, Args)]
struct Text {
    #[arg(short, long)]
    body: Option<String>,
    #[arg(short = 'F', long, conflicts_with = "body")]
    body_file: Option<PathBuf>,
}

impl Text {
    fn read(&self) -> Result<Option<String>> {
        let Some(path) = &self.body_file else {
            return Ok(self.body.clone());
        };
        if path == Path::new("-") {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .context("reading the body")?;
            return Ok(Some(text));
        }
        std::fs::read_to_string(path)
            .map(Some)
            .with_context(|| format!("reading {}", path.display()))
    }
}

#[derive(Debug, Args)]
struct Create {
    #[arg(short, long)]
    title: Option<String>,
    #[command(flatten)]
    text: Text,
    #[arg(short = 'B', long)]
    base: Option<String>,
    #[arg(short = 'H', long)]
    head: Option<String>,
    #[arg(short, long)]
    draft: bool,
    #[arg(short, long)]
    fill: bool,
}

#[derive(Debug, Args)]
struct Merge {
    target: Option<String>,
    #[arg(
        id = "merge",
        short = 'm',
        long = "merge",
        required_unless_present = "rebase",
        conflicts_with = "rebase"
    )]
    with_commit: bool,
    #[arg(short, long)]
    rebase: bool,
    #[arg(short, long)]
    delete_branch: bool,
    #[arg(long)]
    match_head_commit: Option<String>,
}

/// Runs the shim when this program was started as `gh`; `None` for any other name.
#[must_use]
pub fn intercept() -> Option<ExitCode> {
    let exe = std::env::current_exe().ok()?;
    if !exe.file_stem()?.eq_ignore_ascii_case("gh") {
        return None;
    }
    Some(match run(&exe, std::env::args_os().collect()) {
        Ok(code) => code,
        Err(error) => {
            complain(&format!("{error:#}"));
            ExitCode::FAILURE
        }
    })
}

fn complain(message: &str) {
    drop(writeln!(std::io::stderr(), "{message}"));
}

/// The forge of the eval home `exe` is installed in as `bin/gh`; the shim serves no other place.
fn forge_of(exe: &Path) -> Result<Forge> {
    let home = exe
        .parent()
        .and_then(Path::parent)
        .filter(|home| {
            home.to_str()
                .is_some_and(headwork_core::sandbox::is_eval_home)
        })
        .ok_or_else(|| {
            anyhow!(
                "{} is not the gh of an eval home, so it does nothing",
                exe.display()
            )
        })?;
    let home = crate::home::Home::at(Some(home.to_path_buf()))?;
    Ok(Forge::of_home(home.root()))
}

fn run(exe: &Path, args: Vec<OsString>) -> Result<ExitCode> {
    let forge = forge_of(exe)?;
    let line: Vec<String> = args
        .iter()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let here = std::env::current_dir().context("reading the current directory")?;
    let shim = Shim { forge, here };
    let done = shim.answer(args);
    if let Err(error) = &done
        && error.is::<Unsupported>()
    {
        shim.forge
            .note_refused(&shim.here, &format!("gh {}", line.join(" ")))?;
    }
    done
}

struct Shim {
    forge: Forge,
    here: PathBuf,
}

impl Shim {
    fn answer(&self, args: Vec<OsString>) -> Result<ExitCode> {
        let parsed = match Gh::try_parse_from(args) {
            Ok(parsed) => parsed,
            Err(error) if !error.use_stderr() => {
                write!(std::io::stdout(), "{error}")?;
                return Ok(ExitCode::SUCCESS);
            }
            Err(error) => return Err(Unsupported(format!("command line\n{error}")).into()),
        };
        let mut out = std::io::stdout().lock();
        match parsed.command {
            Top::CiReceive { repository } => {
                let mut lines = String::new();
                std::io::stdin()
                    .read_to_string(&mut lines)
                    .context("reading the pushed branches")?;
                self.forge.repo(&repository)?.receive(&lines)?;
                Ok(ExitCode::SUCCESS)
            }
            Top::Run {
                command: Runs::View { id, .. },
            } => {
                let log = self.forge.repo_of_dir(&self.here)?.ci_log(&id)?;
                writeln!(out, "{}", log.trim_end())?;
                Ok(ExitCode::SUCCESS)
            }
            Top::Pr { command } => self.pr(command, &mut out),
        }
    }

    fn current_branch(&self) -> Result<String> {
        let output = Command::new("git")
            .args(["symbolic-ref", "--short", "HEAD"])
            .current_dir(&self.here)
            .output()
            .context("running git")?;
        if !output.status.success() {
            bail!("could not determine the current branch");
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    /// The pull request a number, a URL or a branch names; the current branch's when nothing does.
    fn find(&self, target: Option<&str>) -> Result<(Repo, View)> {
        if let Some(url) = target.filter(|target| target.contains("://")) {
            let (repo, number) = self.forge.repo_of_url(url)?;
            let number = number.ok_or_else(|| anyhow!("`{url}` is not a pull request URL"))?;
            let view = repo.view(repo.pr(number)?)?;
            return Ok((repo, view));
        }
        let repo = self.forge.repo_of_dir(&self.here)?;
        let record = if let Some(number) = target.and_then(|target| target.parse().ok()) {
            repo.pr(number)?
        } else {
            let branch = match target {
                Some(branch) => branch.to_owned(),
                None => self.current_branch()?,
            };
            repo.of_branch(&branch)?
                .ok_or_else(|| anyhow!("no pull requests found for branch \"{branch}\""))?
        };
        let view = repo.view(record)?;
        Ok((repo, view))
    }

    fn pr(&self, command: Pr, out: &mut impl std::io::Write) -> Result<ExitCode> {
        match command {
            Pr::Create(create) => self.create(&create, out)?,
            Pr::View { target, format } => {
                format.check(&PR_FIELDS)?;
                let (repo, view) = self.find(target.as_deref())?;
                if format.json.is_empty() {
                    writeln!(out, "title:\t{}", view.record.title)?;
                    writeln!(out, "state:\t{}", word(view.record.state))?;
                    writeln!(out, "url:\t{}", view.url)?;
                    writeln!(out, "--\n{}", view.record.body)?;
                } else {
                    emit(
                        &fields_of(&repo, &view, &format.json)?,
                        format.jq.as_deref(),
                        out,
                    )?;
                }
            }
            Pr::List {
                state,
                head,
                limit,
                format,
            } => {
                format.check(&PR_FIELDS)?;
                let repo = self.forge.repo_of_dir(&self.here)?;
                let records = repo.list()?.into_iter().filter(|record| {
                    (state == "all" || word(record.state).eq_ignore_ascii_case(&state))
                        && head.as_ref().is_none_or(|head| *head == record.branch)
                });
                let mut listed = Vec::new();
                for record in records.take(limit) {
                    let view = repo.view(record)?;
                    if format.json.is_empty() {
                        writeln!(
                            out,
                            "{}\t{}\t{}\t{}",
                            view.record.number,
                            view.record.title,
                            view.record.branch,
                            word(view.record.state)
                        )?;
                    } else {
                        listed.push(fields_of(&repo, &view, &format.json)?);
                    }
                }
                if !format.json.is_empty() {
                    emit(&Value::Array(listed), format.jq.as_deref(), out)?;
                }
            }
            Pr::Checks { target, format } => {
                format.check(&CHECK_FIELDS)?;
                let (repo, view) = self.find(target.as_deref())?;
                return checks(&repo, &view, &format, out);
            }
            Pr::Merge(merge) => {
                let (repo, view) = self.find(merge.target.as_deref())?;
                let method = if merge.rebase {
                    Method::FastForward
                } else {
                    Method::MergeCommit
                };
                let number = view.record.number;
                repo.merge(number, method, merge.match_head_commit.as_deref())?;
                if merge.delete_branch {
                    repo.delete_branch(&view.record.branch)?;
                }
                complain(&format!("✓ Merged pull request #{number}"));
            }
            Pr::Comment { target, text } => {
                let (repo, view) = self.find(target.as_deref())?;
                let body = text.read()?.context("give the comment with --body")?;
                let comment = repo.comment(view.record.number, FORGE_USER, &body)?;
                writeln!(out, "{}#issuecomment-{}", view.url, comment.id)?;
            }
        }
        Ok(ExitCode::SUCCESS)
    }

    fn create(&self, create: &Create, out: &mut impl std::io::Write) -> Result<()> {
        let repo = self.forge.repo_of_dir(&self.here)?;
        let branch = match &create.head {
            Some(head) => head.clone(),
            None => self.current_branch()?,
        };
        let mut title = create.title.clone();
        let mut body = create.text.read()?;
        if create.fill {
            let output = Command::new("git")
                .args(["log", "-1", "--format=%s%x00%b", &branch])
                .current_dir(&self.here)
                .output()
                .context("running git")?;
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            let (subject, rest) = text.split_once('\0').unwrap_or((text.as_str(), ""));
            title = title.or_else(|| Some(subject.trim().to_owned()));
            body = body.or_else(|| Some(rest.trim().to_owned()));
        }
        let title = title.filter(|title| !title.is_empty()).context(
            "must provide `--title` and `--body` (or `--fill`) when not running interactively",
        )?;
        let record = repo.open(&NewPr {
            branch: &branch,
            base: create.base.as_deref(),
            title: &title,
            body: body.as_deref().unwrap_or_default(),
            draft: create.draft,
        })?;
        writeln!(out, "{}", repo.url_of(record.number))?;
        Ok(())
    }
}

const fn word(state: State) -> &'static str {
    match state {
        State::Open => "OPEN",
        State::Merged => "MERGED",
        State::Closed => "CLOSED",
    }
}

fn checks(
    repo: &Repo,
    view: &View,
    format: &Format,
    out: &mut impl std::io::Write,
) -> Result<ExitCode> {
    if view.checks.is_empty() {
        bail!("no checks reported on the '{}' branch", view.record.branch);
    }
    let link = view
        .head
        .as_deref()
        .map_or_else(|| view.url.clone(), |head| repo.run_url(head));
    let rows: Vec<(&str, &str, &str)> = view
        .checks
        .iter()
        .map(|check| {
            let (bucket, state) = match check.bucket {
                Bucket::Pending => ("pending", "IN_PROGRESS"),
                Bucket::Pass => ("pass", "SUCCESS"),
                Bucket::Fail => ("fail", "FAILURE"),
            };
            (check.name.as_str(), bucket, state)
        })
        .collect();
    if format.json.is_empty() {
        for (name, bucket, _) in &rows {
            writeln!(out, "{name}\t{bucket}\t0\t{link}")?;
        }
    } else {
        let mut listed = Vec::new();
        for (name, bucket, state) in &rows {
            let known = json!({
                "name": name, "bucket": bucket, "state": state, "link": link, "workflow": "", "event": "",
            });
            listed.push(pick(&known, &format.json));
        }
        emit(&Value::Array(listed), format.jq.as_deref(), out)?;
    }
    Ok(match view.checks_state() {
        ChecksState::Failing => ExitCode::FAILURE,
        ChecksState::Pending => ExitCode::from(EXIT_PENDING),
        ChecksState::None | ChecksState::Passing => ExitCode::SUCCESS,
    })
}

fn fields_of(repo: &Repo, view: &View, names: &[String]) -> Result<Value> {
    let record = &view.record;
    let rollup: Vec<Value> = view
        .checks
        .iter()
        .map(|check| {
            let (status, conclusion) = match check.bucket {
                Bucket::Pending => ("IN_PROGRESS", ""),
                Bucket::Pass => ("COMPLETED", "SUCCESS"),
                Bucket::Fail => ("COMPLETED", "FAILURE"),
            };
            json!({"name": check.name, "status": status, "conclusion": conclusion})
        })
        .collect();
    let commits: Vec<Value> = repo
        .commits(view)?
        .into_iter()
        .map(|commit| {
            json!({"oid": commit.oid, "messageHeadline": commit.headline, "messageBody": commit.body})
        })
        .collect();
    let comments: Vec<Value> = repo
        .comments(record.number)?
        .into_iter()
        .map(|comment| {
            json!({"author": {"login": comment.author}, "body": comment.body, "createdAt": comment.created_at})
        })
        .collect();
    let mergeable = match view.mergeable {
        Mergeable::Mergeable => "MERGEABLE",
        Mergeable::Conflicting => "CONFLICTING",
        Mergeable::Unknown => "UNKNOWN",
    };
    let known = json!({
        "number": record.number,
        "state": word(record.state),
        "url": view.url,
        "title": record.title,
        "body": record.body,
        "isDraft": record.draft,
        "createdAt": record.created_at,
        "updatedAt": record.updated_at,
        "mergedAt": record.merged_at,
        "mergeCommit": record.merged.as_ref().map(|merged| json!({"oid": merged.commit})),
        "headRefName": record.branch,
        "headRefOid": view.head,
        "baseRefName": record.base,
        "statusCheckRollup": rollup,
        "reviewDecision": "",
        "mergeable": mergeable,
        "commits": commits,
        "comments": comments,
    });
    Ok(pick(&known, names))
}

/// The fields of `known` named by `names`, which [`Format::check`] has let through.
fn pick(known: &Value, names: &[String]) -> Value {
    Value::Object(
        names
            .iter()
            .map(|name| {
                let value = known.get(name).cloned().unwrap_or(Value::Null);
                (name.clone(), value)
            })
            .collect(),
    )
}

/// The steps of a `--jq` path, each a field name (empty for none) and whether `[]` follows it. Only such paths are
/// known, such as `.url`, `.[].number` or `.commits[].oid`.
fn steps(path: &str) -> Result<Vec<(&str, bool)>> {
    let unknown = || unsupported_jq(path);
    let rest = path.strip_prefix('.').ok_or_else(unknown)?;
    rest.split('.')
        .map(|part| {
            let (name, each) = part
                .strip_suffix("[]")
                .map_or((part, false), |name| (name, true));
            let recurses = part.is_empty() && !rest.is_empty();
            if !recurses && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                Ok((name, each))
            } else {
                Err(unknown().into())
            }
        })
        .collect()
}

fn unsupported_jq(path: &str) -> Unsupported {
    Unsupported(format!(
        "--jq `{path}`: only field paths and `[]` over arrays"
    ))
}

/// Writes `value` as JSON, or what the `--jq` path `path` leads to in it, strings bare.
fn emit(value: &Value, path: Option<&str>, out: &mut impl std::io::Write) -> Result<()> {
    let Some(path) = path else {
        writeln!(out, "{value}")?;
        return Ok(());
    };
    let mut found = vec![value];
    for (name, each) in steps(path)? {
        if !name.is_empty() {
            found = found
                .into_iter()
                .map(|value| value.get(name).unwrap_or(&Value::Null))
                .collect();
        }
        if each {
            let mut items = Vec::new();
            for value in found {
                items.extend(value.as_array().ok_or_else(|| unsupported_jq(path))?);
            }
            found = items;
        }
    }
    for value in found {
        match value {
            Value::String(text) => writeln!(out, "{text}")?,
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::Array(_)
            | Value::Object(_) => {
                writeln!(out, "{value}")?;
            }
        }
    }
    Ok(())
}
