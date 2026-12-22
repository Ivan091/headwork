//! The rule `release-raw`: a managed session starts a headwork release with the `release` tool, never with raw `gh`.
//!
//! The tool checks who asked, the gate and that no release runs, then logs and watches the run; a raw dispatch skips all
//! of it (`docs/decisions/2026-12-22-release-on-the-users-word.md`). Only the repository of `[update] project` counts: a
//! workflow called `release` elsewhere is its own project's business.

use super::shell::SimpleCommand;
use super::{Decision, RuleId, Scope};
use crate::release::{WORKFLOW, WORKFLOW_NAME};

/// The options of `gh workflow run` whose value is the next word, or the rest of the same word.
const VALUED: &[(char, &str)] = &[
    ('R', "repo"),
    ('r', "ref"),
    ('f', "raw-field"),
    ('F', "field"),
];

#[derive(Debug, Default)]
struct Words<'a> {
    positional: Vec<&'a str>,
    repo: Option<&'a str>,
}

impl<'a> Words<'a> {
    fn of(args: &'a [String]) -> Self {
        let mut found = Self::default();
        let mut args = args.iter().map(String::as_str);
        while let Some(arg) = args.next() {
            let (name, inline) = if let Some(long) = arg.strip_prefix("--") {
                let (name, inline) = long
                    .split_once('=')
                    .map_or((long, None), |(name, value)| (name, Some(value)));
                (
                    VALUED.iter().map(|(_, long)| *long).find(|l| *l == name),
                    inline,
                )
            } else if let Some(short) = arg.strip_prefix('-') {
                let mut rest = short.chars();
                let flag = rest.next();
                let name = VALUED
                    .iter()
                    .find(|(short, _)| Some(*short) == flag)
                    .map(|(_, long)| *long);
                let inline = Some(rest.as_str())
                    .filter(|value| !value.is_empty())
                    .map(|value| value.strip_prefix('=').unwrap_or(value));
                (name, inline)
            } else {
                found.positional.push(arg);
                continue;
            };
            let Some(name) = name else { continue };
            let value = inline.or_else(|| args.next());
            if name == "repo" {
                found.repo = value;
            }
        }
        found
    }
}

/// `owner/name` of a repository named as `gh` takes it: `owner/name`, `host/owner/name` or a URL.
fn repo_name(named: &str) -> Option<String> {
    let named = named.trim_end_matches('/');
    let named = named.strip_suffix(".git").unwrap_or(named);
    let mut parts = named.rsplit(['/', ':']);
    let name = parts.next().filter(|part| !part.is_empty())?;
    let owner = parts.next().filter(|part| !part.is_empty())?;
    Some(format!("{owner}/{name}"))
}

fn is_release_workflow(word: &str) -> bool {
    let file = word.rsplit(['/', '\\']).next().unwrap_or(word);
    file.eq_ignore_ascii_case(WORKFLOW) || word.eq_ignore_ascii_case(WORKFLOW_NAME)
}

/// Whose release workflow a line dispatches.
#[derive(Debug)]
enum Target {
    /// The repository the line names.
    Named(String),
    /// The repository of the folder the line runs in.
    Folder,
}

impl From<Option<String>> for Target {
    fn from(named: Option<String>) -> Self {
        named.map_or(Self::Folder, Self::Named)
    }
}

/// The target of a `gh api` path that dispatches the release workflow (`{owner}/{repo}` stands for the folder's).
fn api_dispatch(word: &str) -> Option<Target> {
    let path = word.split('?').next().unwrap_or(word).trim_matches('/');
    let front = path.strip_suffix(&format!("/actions/workflows/{WORKFLOW}/dispatches"))?;
    Some(
        Some(front)
            .filter(|front| !front.contains(['{', '$']))
            .and_then(repo_name)
            .into(),
    )
}

/// The target of a dispatch of a release workflow; `None` for any other command.
fn dispatched(command: &SimpleCommand) -> Option<Target> {
    if command.program_name() != "gh" {
        return None;
    }
    let words = Words::of(command.args());
    let target = match words.positional.as_slice() {
        ["workflow", "run", workflow, ..] if is_release_workflow(workflow) => {
            words.repo.and_then(repo_name).into()
        }
        ["api", ..] => command.args().iter().find_map(|arg| api_dispatch(arg))?,
        _ => return None,
    };
    let from_environment = || {
        command
            .inherited_assignments()
            .chain(command.own_assignments())
            .filter(|(name, _)| *name == "GH_REPO")
            .last()
            .and_then(|(_, value)| repo_name(value))
            .into()
    };
    Some(match target {
        Target::Named(_) => target,
        Target::Folder => from_environment(),
    })
}

/// Refuses a raw dispatch of headwork's release workflow, run in `cwd` (`None` when the guard cannot tell the folder).
///
/// A repository the line names decides; without one the folder does, and only a folder of another configured project
/// clears it.
pub(super) fn check_release_raw(
    scope: &Scope,
    command: &SimpleCommand,
    cwd: Option<&str>,
) -> Option<Decision> {
    let released = scope.release_repo.as_deref()?;
    let elsewhere = match dispatched(command)? {
        Target::Named(named) => !named.eq_ignore_ascii_case(released),
        Target::Folder => cwd
            .map(|cwd| scope.places.resolve(&scope.cwd, cwd))
            .is_some_and(|folder| {
                scope
                    .other_projects
                    .iter()
                    .any(|root| folder.is_within(root))
            }),
    };
    (!elsewhere).then(|| {
        Decision::deny(
            RuleId::ReleaseRaw,
            format!(
                "a headwork release starts with the `release` tool, never with raw `gh`: the tool checks the gate, logs the \
                 release and watches it. Call it when the user asks for a release in their own words; a worker of \
                 headwork first asks with an `AskUserQuestion` headed `Allow` that names `{}`. For another repository \
                 name it with `--repo owner/name`",
                crate::release::COMMAND
            ),
        )
    })
}
