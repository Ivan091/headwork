//! The rule `epic-merge-hold`: a part of an integration epic opens its pull request against the epic branch and does not
//! merge it while its dependencies are not done (`docs/decisions/2026-11-29-epic-integration-branch.md`, points 3 and 6).

use super::shell::{SimpleCommand, commands};
use super::{Decision, EpicPr, RuleId, Scope};

/// The refusal of a `gh pr merge` held back by the part's hold, or of a `gh pr create` that does not target its base.
pub(super) fn check_epic_pr(scope: &Scope, command: &SimpleCommand) -> Option<Decision> {
    if command.program_name() != "gh" {
        return None;
    }
    let args: Vec<&str> = command.args().iter().map(String::as_str).collect();
    match (&scope.epic_pr, after_globals(&args)) {
        (EpicPr::Unread(error), ["pr", "merge" | "create", ..]) => Some(Decision::deny(
            RuleId::EpicMergeHold,
            format!("could not read the epic facts: {error}"),
        )),
        (EpicPr::Part { hold, .. }, ["pr", "merge", ..]) => hold.as_ref().map(|reason| {
            Decision::deny(
                RuleId::EpicMergeHold,
                format!("`gh pr merge` is held: {reason}"),
            )
        }),
        (EpicPr::Part { base, .. }, ["pr", "create", rest @ ..]) => {
            let base = base.as_deref()?;
            (!names_base(rest, base)).then(|| {
                Decision::deny(
                    RuleId::EpicMergeHold,
                    format!(
                        "a part of an integration epic opens its pull request against the epic branch: run `gh pr create --base {base}`"
                    ),
                )
            })
        }
        _ => None,
    }
}

const MERGE_VALUE_FLAGS: &[&str] = &[
    "-t",
    "--subject",
    "-b",
    "--body",
    "-F",
    "--body-file",
    "-A",
    "--author-email",
    "--match-head-commit",
    "-R",
    "--repo",
];

/// The pull request a `gh pr merge` command names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeTarget {
    /// The number, URL or branch given, or `None` for the pull request of the current branch.
    pub pr: Option<String>,
    /// The repository a `-R`/`--repo` option names (`owner/name` or a URL), or `None` for the one checked out.
    pub repo: Option<String>,
}

/// The value of a `-R`/`--repo` option starting at `args[0]`, and how many arguments it took.
fn repo_option<'a>(args: &[&'a str]) -> Option<(&'a str, usize)> {
    match args {
        ["-R" | "--repo", value, ..] => Some((value, 2)),
        [flag, ..] => flag
            .strip_prefix("--repo=")
            .or_else(|| flag.strip_prefix("-R="))
            .map(|value| (value, 1)),
        [] => None,
    }
}

/// The arguments of a `gh` command after its global `-R/--repo` option.
fn after_globals<'a, 'b>(args: &'b [&'a str]) -> &'b [&'a str] {
    let mut rest = args;
    loop {
        rest = match rest {
            ["-R" | "--repo", _, tail @ ..] => tail,
            [flag, tail @ ..] if flag.starts_with("--repo=") || flag.starts_with("-R=") => tail,
            _ => return rest,
        };
    }
}

/// The merge a `gh` command's arguments (after the program) run, if they are `pr merge`: the pull request it names,
/// skipping flags and the values of the flags that take one.
#[must_use]
pub fn merge_pr_arg(args: &[&str]) -> Option<MergeTarget> {
    let rest = after_globals(args);
    let ["pr", "merge", rest @ ..] = rest else {
        return None;
    };
    let mut repo = global_repo(args);
    let mut pr = None;
    let mut index = 0;
    while let Some(arg) = rest.get(index) {
        if let Some((value, taken)) = repo_option(rest.get(index..).unwrap_or_default()) {
            repo = Some(value.to_owned());
            index += taken;
        } else if MERGE_VALUE_FLAGS.contains(arg) {
            index += 2;
        } else {
            if pr.is_none() && !arg.starts_with('-') {
                pr = Some((*arg).to_owned());
            }
            index += 1;
        }
    }
    Some(MergeTarget { pr, repo })
}

/// The repository the global `-R`/`--repo` options before the subcommand name, the last one winning.
fn global_repo(args: &[&str]) -> Option<String> {
    let mut rest = args;
    let mut repo = None;
    while let Some((value, taken)) = repo_option(rest) {
        repo = Some(value.to_owned());
        rest = rest.get(taken..).unwrap_or_default();
    }
    repo
}

/// The `gh pr merge` a Bash command line runs, if any simple command of it is one.
#[must_use]
pub fn merge_target(line: &str) -> Option<MergeTarget> {
    commands(line).iter().find_map(|command| {
        if command.program_name() != "gh" {
            return None;
        }
        let args: Vec<&str> = command.args().iter().map(String::as_str).collect();
        merge_pr_arg(&args)
    })
}

fn names_base(args: &[&str], base: &str) -> bool {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let value = match *arg {
            "--base" | "-B" => iter.next().copied(),
            other => other
                .strip_prefix("--base=")
                .or_else(|| other.strip_prefix("-B=")),
        };
        if value == Some(base) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arg(pr: &str) -> MergeTarget {
        MergeTarget {
            pr: Some(pr.to_owned()),
            repo: None,
        }
    }

    fn in_repo(pr: Option<&str>, repo: &str) -> MergeTarget {
        MergeTarget {
            pr: pr.map(str::to_owned),
            repo: Some(repo.to_owned()),
        }
    }

    const CURRENT: Option<MergeTarget> = Some(MergeTarget {
        pr: None,
        repo: None,
    });

    #[test]
    fn the_pull_request_argument_skips_flags_and_their_values() {
        let table: &[(&str, Option<MergeTarget>)] = &[
            ("gh pr merge 12", Some(arg("12"))),
            ("gh pr merge 12 --squash --delete-branch", Some(arg("12"))),
            ("gh pr merge -t \"a title\" 12", Some(arg("12"))),
            ("gh pr merge --body msg 12", Some(arg("12"))),
            ("gh pr merge --subject=s --body=b 12", Some(arg("12"))),
            (
                "gh pr merge -F notes.md -A a@b.c --match-head-commit abc 12",
                Some(arg("12")),
            ),
            ("gh pr merge --squash 12", Some(arg("12"))),
            ("gh pr merge", CURRENT),
            ("gh pr merge --auto --squash", CURRENT),
            ("gh pr merge -b", CURRENT),
            ("gh -R o/r pr merge 12", Some(in_repo(Some("12"), "o/r"))),
            ("gh --repo o/r pr merge", Some(in_repo(None, "o/r"))),
            ("gh --repo=o/r pr merge 7", Some(in_repo(Some("7"), "o/r"))),
            (
                "gh pr merge 7 -R o/r --squash",
                Some(in_repo(Some("7"), "o/r")),
            ),
            ("gh pr merge --repo=o/r", Some(in_repo(None, "o/r"))),
            (
                "gh pr merge https://github.com/o/r/pull/9",
                Some(arg("https://github.com/o/r/pull/9")),
            ),
            ("gh pr merge my-branch --merge", Some(arg("my-branch"))),
            ("cd x && gh pr merge 12 && echo done", Some(arg("12"))),
            ("echo a; gh pr merge --squash 3 | cat", Some(arg("3"))),
            ("gh pr view 12", None),
            ("gh pr create --base b", None),
            ("echo gh pr merge 12", None),
            ("git merge 12", None),
        ];
        for (line, want) in table {
            assert_eq!(merge_target(line), *want, "{line}");
        }
    }

    #[test]
    fn merge_pr_arg_reads_bare_arguments() {
        assert_eq!(
            merge_pr_arg(&["pr", "merge", "-R", "o/r", "5"]),
            Some(in_repo(Some("5"), "o/r"))
        );
        assert_eq!(merge_pr_arg(&["pr", "list"]), None);
    }
}
