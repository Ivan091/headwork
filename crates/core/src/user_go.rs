//! The guard of the user-only commands a spawn's brief names.
//!
//! A user-only command (publishing, uploads, releases) runs only after the user allowed it for the task with an
//! `AskUserQuestion` headed `Allow` in the worker's own session; the go is the user's tap there, never the brief. A task
//! whose brief names a user-only command must be a main-only kind: publishing runs in the main checkout.
//! A lead's part follows the same rule and may besides name only the user-only commands the user allowed its lead;
//! such a part runs in the main checkout under its lead's main-only kind (`part_spawn`). `headwork release` is the
//! exception ([`crate::release::COMMAND`]): it runs on GitHub, so a task of any kind may name it and ask for it.
//! A command in backticks that the words right before it forbid ("never run `x`") names nothing.

use crate::config::EXPLORE_KIND;
use crate::eval;
use crate::guard::Reserved;
use crate::names::ProjectName;
use crate::release;

/// What a spawn names: its project, kind and brief.
#[derive(Debug, Clone, Copy)]
pub struct GoFacts<'a> {
    /// The project.
    pub project: &'a ProjectName,
    /// The project's main-only kinds.
    pub main_only: &'a [String],
    /// Every pattern an `Allow` ask may name ([`crate::Config::all_allowable`]).
    pub user_only: &'a [String],
    /// The forms of them any session may run ([`crate::Config::all_user_only_except`]).
    pub user_only_except: &'a [String],
    /// The task kind.
    pub kind: &'a str,
    /// The brief's text.
    pub brief: &'a str,
    /// For a lead's part, the user-only patterns the user allowed its lead; `None` for any other task.
    pub lead_allowed: Option<&'a [String]>,
}

/// Why a brief may not name a user-only command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GoRefusal {
    /// A user-only command named by a task whose kind is not main-only.
    #[error(
        "the task names `{pattern}` as a command to run in the line \"{line}\", a user-only command, but kind `{kind}` of \
         {project} is not main-only: {}. If the line only mentions it, drop the name or forbid it right before it, as in \
         \"never run `{pattern}`\": the worker rules already keep it the user's. The console fixes a planned item with \
         `backlog_edit` of its brief (at most {brief_max} characters)",
        kind_hint(.project, .suggested),
        brief_max = crate::backlog::BRIEF_MAX
    )]
    NotMainOnly {
        /// The project.
        project: ProjectName,
        /// The kind asked for.
        kind: String,
        /// The user-only pattern named.
        pattern: String,
        /// The brief line that names it, trimmed.
        line: String,
        /// The main-only kinds to use instead, best first; empty when the project has none.
        suggested: Vec<String>,
    },
    /// A part that names a user-only command the user has not allowed its lead.
    #[error(
        "the part names `{0}`, a user-only command the user has not allowed its lead; a part may name only the user-only \
         commands its lead was allowed. If the brief only warns against it, write it as \"never run `{0}`\""
    )]
    NotLeadAllowed(String),
}

/// The fix for a user-only command under a kind that is not main-only.
fn kind_hint(project: &ProjectName, suggested: &[String]) -> String {
    match suggested {
        [] => format!(
            "{project} has no main-only kind, so add one, such as `publish`, to its `main_only` in config.toml and spawn with \
             `--kind <kind> --main`"
        ),
        [kind] => format!("spawn it with `--kind {kind} --main`"),
        kinds => format!(
            "spawn it with `--kind <kind> --main`, the kind one of {}",
            quoted_list(kinds)
        ),
    }
}

/// Words in backticks, joined by commas.
#[must_use]
pub fn quoted_list(words: &[String]) -> String {
    words
        .iter()
        .map(|word| format!("`{word}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Checks the user-only commands a spawn's brief names.
///
/// # Errors
///
/// Returns a [`GoRefusal`] when a part names a user-only command its lead was not allowed, or when any other task's
/// brief names a user-only command while its kind is not main-only. A task of kind `explore` may quote them: an explorer
/// edits nothing and its guard refuses the command itself.
pub fn check_go(facts: &GoFacts<'_>) -> Result<(), GoRefusal> {
    let named: Vec<(String, String)> = named_with_lines(
        facts.brief,
        &Reserved {
            patterns: facts.user_only,
            except: facts.user_only_except,
        },
    )
    .into_iter()
    .filter(|(pattern, _)| needs_main_only(pattern))
    .collect();
    if let Some(allowed) = facts.lead_allowed
        && let Some((pattern, _)) = named.iter().find(|(pattern, _)| !allowed.contains(pattern))
    {
        return Err(GoRefusal::NotLeadAllowed(pattern.clone()));
    }
    match named.into_iter().next() {
        Some((pattern, line))
            if facts.kind != EXPLORE_KIND
                && !facts.main_only.iter().any(|kind| kind == facts.kind) =>
        {
            Err(GoRefusal::NotMainOnly {
                line,
                project: facts.project.clone(),
                kind: facts.kind.to_owned(),
                suggested: suggested_kinds(&pattern, facts.main_only),
                pattern,
            })
        }
        _ => Ok(()),
    }
}

/// Whether a user-only pattern runs in the main checkout and so needs a main-only kind: all but `headwork release`,
/// which runs on GitHub, and the paid eval commands, which run over eval homes of the task's own checkout.
fn needs_main_only(pattern: &str) -> bool {
    ![release::COMMAND, eval::LIVE_RUN, eval::RELEASE_BASELINE].contains(&pattern)
}

/// The user-only patterns the commands of a brief run, in configured order.
///
/// Commands in backticks and in fenced code blocks count. Prose outside them names nothing, so "the user publishes"
/// is no command, and neither does a command in backticks that the words right before it forbid or introduce as
/// context ("after `x`", "the wrapper `x`"). A fenced block always counts.
#[must_use]
pub fn named_user_only(brief: &str, reserved: &Reserved<'_>) -> Vec<String> {
    named_with_lines(brief, reserved)
        .into_iter()
        .map(|(pattern, _)| pattern)
        .collect()
}

/// The user-only patterns a brief names, in configured order, each with the first line that names it.
fn named_with_lines(brief: &str, reserved: &Reserved<'_>) -> Vec<(String, String)> {
    let mut fenced = false;
    let mut found: Vec<(Vec<&str>, &str)> = Vec::new();
    for line in brief.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            found.push((reserved.named_in(line), line));
            continue;
        }
        let mut pieces = line.split('`');
        let mut before = pieces.next().unwrap_or_default();
        let mut negated = false;
        while let Some(span) = pieces.next() {
            let Some(after) = pieces.next() else {
                found.push((reserved.named_in(span), line));
                break;
            };
            negated = forbidden(before, negated);
            if !negated && !mentioned(before) {
                found.push((reserved.named_in(span), line));
            }
            before = after;
        }
    }
    reserved
        .patterns
        .iter()
        .filter_map(|pattern| {
            found
                .iter()
                .find(|(named, _)| named.contains(&pattern.as_str()))
                .map(|(_, line)| (pattern.clone(), line.trim().to_owned()))
        })
        .collect()
}

/// The words that introduce a command named as context, not as a thing to run: "the hourly release wrapper `x`".
const MENTION_CUES: &[&str] = &[
    "after",
    "see",
    "named",
    "called",
    "script",
    "wrapper",
    "of",
    "from",
    "cites",
    "mentions",
    "mentioned",
    "context",
];

/// Whether the text right before a command in backticks introduces it as a mention ("what pipeline-check runs after
/// `x`", "the wrapper `x`"). A run verb right before it, or any other word, leaves it a command to run.
fn mentioned(before: &str) -> bool {
    let lower = before.to_lowercase();
    lower
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | '"' | '\u{201c}'))
        .map(|word| word.trim_matches(['-', '*', '_']))
        .rfind(|word| !word.is_empty())
        .is_some_and(|last| MENTION_CUES.contains(&last))
}

/// The words that forbid what follows them: "never", "not" (as in "do not", "must not"), "don't", "no", "nor".
const NEGATIONS: &[&str] = &[
    "never",
    "not",
    "don't",
    "dont",
    "no",
    "nor",
    "mustn't",
    "shouldn't",
];

/// The verbs that may stand between a negation and the command it forbids: "never run `x`".
const COMMAND_VERBS: &[&str] = &["run", "call", "use", "execute", "invoke", "start", "type"];

/// The words that join a command to the one before it, so it shares that one's negation: "never run `x` or `y`".
const JOINERS: &[&str] = &["or", "nor", ",", ", or", ", nor"];

/// Whether the text between the previous command in backticks (or the line's start) and this one forbids this one.
///
/// It does when it ends with a negation, optionally followed by one command verb ("never run", "do not call", "no"),
/// or when it is only `or`, `nor` or a comma after a forbidden command ("never run `x` or `y`"). Anything else counts,
/// so "never" in an earlier sentence or clause, "do not forget to run", "whether or not", `and`, or a joiner with a
/// verb ("or run") forbid nothing and the guard stays closed. A bare "no" before a command ("there is no `x` on CI")
/// forbids it too: a mention that runs nothing, which the worker's own guard still refuses to run.
fn forbidden(before: &str, previous_forbidden: bool) -> bool {
    let lower = before.to_lowercase().replace(['\u{2019}', '\u{2018}'], "'");
    let quote_or_space =
        |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\u{201c}' | '\u{201d}' | '(');
    let clause = lower.trim_end_matches(quote_or_space);
    if previous_forbidden && JOINERS.contains(&clause.trim_start_matches(quote_or_space)) {
        return true;
    }
    let words: Vec<&str> = clause
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | '"' | '\u{201c}'))
        .map(|word| word.trim_matches(['-', '*', '_']))
        .filter(|word| !word.is_empty())
        .collect();
    let words = match words.split_last() {
        Some((last, rest)) if COMMAND_VERBS.contains(last) => rest,
        _ => words.as_slice(),
    };
    match words {
        [.., "or", "not"] | [] => false,
        [.., last] => NEGATIONS.contains(last),
    }
}

/// The main-only kinds whose name the pattern holds, such as `release` for `scripts/release.sh`; all of them when none
/// does.
fn suggested_kinds(pattern: &str, main_only: &[String]) -> Vec<String> {
    let lower = pattern.to_lowercase();
    let matching: Vec<String> = main_only
        .iter()
        .filter(|kind| lower.contains(&kind.to_lowercase()))
        .cloned()
        .collect();
    if matching.is_empty() {
        main_only.to_vec()
    } else {
        matching
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        clippy::panic,
        reason = "tests fail loudly on an unexpected error"
    )]

    use super::*;
    use crate::release;

    fn strings(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    struct Case {
        kind: &'static str,
        brief: &'static str,
    }

    fn check(case: &Case) -> Result<(), GoRefusal> {
        let Ok(project) = ProjectName::new("me-studio") else {
            return Ok(());
        };
        let main_only = strings(&["dashboard", "library-import", "publish"]);
        let user_only = strings(&[
            "me-studio publish",
            "scripts/release.sh",
            "scripts/studio-publish.sh",
        ]);
        check_go(&GoFacts {
            project: &project,
            main_only: &main_only,
            user_only: &user_only,
            user_only_except: &[],
            kind: case.kind,
            brief: case.brief,
            lead_allowed: None,
        })
    }

    fn check_part(brief: &str, lead_allowed: &[&str]) -> Result<(), GoRefusal> {
        check_part_of_kind("publish", brief, lead_allowed)
    }

    fn check_part_of_kind(kind: &str, brief: &str, lead_allowed: &[&str]) -> Result<(), GoRefusal> {
        let Ok(project) = ProjectName::new("me-studio") else {
            return Ok(());
        };
        let main_only = strings(&["publish"]);
        let user_only = strings(USER_ONLY);
        let lead_allowed = strings(lead_allowed);
        check_go(&GoFacts {
            project: &project,
            main_only: &main_only,
            user_only: &user_only,
            user_only_except: &[],
            kind,
            brief,
            lead_allowed: Some(&lead_allowed),
        })
    }

    #[test]
    fn a_paid_eval_command_forces_no_kind_and_no_lead_allowance() {
        let project = ProjectName::new("headwork").unwrap();
        let user_only = strings(&[eval::LIVE_RUN, eval::RELEASE_BASELINE]);
        check_go(&GoFacts {
            project: &project,
            main_only: &[],
            user_only: &user_only,
            user_only_except: &[],
            kind: "code",
            brief: "Tell the user to run `headwork eval baseline` and `headwork eval run --tier live -k 3`.",
            lead_allowed: Some(&[]),
        })
        .unwrap();
    }

    #[test]
    fn a_headwork_release_forces_no_kind() {
        let project = ProjectName::new("headwork").unwrap();
        let user_only = strings(&[release::COMMAND, "scripts/publish.sh"]);
        let main_only = strings(&["publish"]);
        let check = |brief: &str| {
            check_go(&GoFacts {
                project: &project,
                main_only: &main_only,
                user_only: &user_only,
                user_only_except: &[],
                kind: "code",
                brief,
                lead_allowed: None,
            })
        };
        assert_eq!(
            check("Build `headwork release` and document it."),
            Ok(()),
            "a brief may name it"
        );
        assert!(
            check("Run `scripts/publish.sh` now.").is_err(),
            "other commands stay main-only"
        );
    }

    const USER_ONLY: &[&str] = &[
        "me-studio publish",
        "scripts/release.sh",
        "scripts/studio-publish.sh",
    ];

    #[test]
    fn a_forbidden_command_names_nothing() {
        let table: &[(&str, &str)] = &[
            ("never run", "Never run `scripts/release.sh`."),
            (
                "do not run",
                "Fix the bug. Do not run `scripts/release.sh`.",
            ),
            (
                "don't",
                "Don't run `me-studio publish embed`; the user does.",
            ),
            ("curly don't", "Don\u{2019}t run `me-studio publish embed`."),
            ("must not", "The worker must not call `scripts/release.sh`."),
            ("no", "No `scripts/release.sh`, no `me-studio publish`."),
            ("never without verb", "Never `scripts/release.sh`."),
            ("quoted", "Never run \"`scripts/release.sh`\"."),
            (
                "list with or",
                "Never run `scripts/release.sh` or `me-studio publish x`.",
            ),
            (
                "list with commas",
                "Do not run `scripts/release.sh`, `me-studio publish x`, or `scripts/studio-publish.sh`.",
            ),
            ("bullet", "- never run `scripts/release.sh`"),
            ("bold", "**Never** run `scripts/release.sh`."),
            ("upper case", "NEVER RUN `scripts/release.sh`"),
            (
                "no as a statement",
                "There is no `scripts/release.sh` on CI.",
            ),
            ("with no", "Ship it with no `scripts/release.sh`."),
            ("no after punctuation", "Tests: no `scripts/release.sh`."),
            (
                "quoted list",
                "Never run \"`scripts/release.sh`\" or \"`me-studio publish x`\".",
            ),
        ];
        for (name, brief) in table {
            assert_eq!(
                named_user_only(
                    brief,
                    &Reserved {
                        patterns: &strings(USER_ONLY),
                        except: &[],
                    }
                ),
                Vec::<String>::new(),
                "{name}: {brief}"
            );
            assert_eq!(
                check(&Case {
                    kind: "task",
                    brief,
                }),
                Ok(()),
                "{name}: a worktree task may forbid it"
            );
        }
    }

    const STILL_COUNTS: &[(&str, &str, &[&str])] = &[
        (
            "plain",
            "Run `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "never in another sentence",
            "Never skip the tests. Run `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "never in another clause",
            "Do not wait, run `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "never after a semicolon",
            "Never guess; run `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "do not forget",
            "Do not forget to run `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "a verb after the negation",
            "Never skip `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "and after a forbidden one",
            "Never run `cargo clean` and `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "or with a verb",
            "Never run `cargo clean`, or run `scripts/release.sh` instead.",
            &["scripts/release.sh"],
        ),
        (
            "then after a forbidden one",
            "Never run `cargo clean`, then run `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "not with a comma",
            "Whether or not, `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "no with a comma",
            "No, run `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "a word ending in no",
            "Piano `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "unclosed backtick",
            "Never run `cargo clean` then `scripts/release.sh",
            &["scripts/release.sh"],
        ),
        (
            "fenced after never",
            "Never run this by hand:\n\n```bash\nscripts/release.sh\n```\n",
            &["scripts/release.sh"],
        ),
        (
            "fenced never",
            "```bash\n# never\nnever run scripts/release.sh\nscripts/release.sh\n```\n",
            &["scripts/release.sh"],
        ),
        (
            "whether or not",
            "Whether or not `scripts/release.sh` passes, report it.",
            &["scripts/release.sh"],
        ),
        (
            "or not before a verb",
            "Tests or not, run `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "a sentence break after a forbidden one",
            "Never run `cargo clean`. Or `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "a unicode comma after a forbidden one",
            "Never run `cargo clean`\u{ff0c} `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "a chain broken by and",
            "Never run `cargo clean` and `cargo doc`, `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
        (
            "one forbidden, one asked",
            "Never run `me-studio publish x`.\nThen run `scripts/release.sh`.",
            &["scripts/release.sh"],
        ),
    ];

    #[test]
    fn a_command_not_forbidden_right_before_it_still_counts() {
        for (name, brief, expected) in STILL_COUNTS {
            assert_eq!(
                named_user_only(
                    brief,
                    &Reserved {
                        patterns: &strings(USER_ONLY),
                        except: &[],
                    }
                ),
                strings(expected),
                "{name}: {brief}"
            );
            assert!(
                matches!(
                    check(&Case {
                        kind: "task",
                        brief,
                    }),
                    Err(GoRefusal::NotMainOnly { .. })
                ),
                "{name}: a worktree task is refused"
            );
        }
    }

    #[test]
    fn a_command_named_as_context_is_no_command_to_run() {
        for (name, brief) in [
            ("after", "pipeline-check runs after `scripts/release.sh`."),
            (
                "wrapper",
                "The hourly release wrapper `scripts/release.sh` writes it.",
            ),
            (
                "cites",
                "The analysis cites `scripts/release.sh` as evidence.",
            ),
        ] {
            assert_eq!(
                check(&Case {
                    kind: "task",
                    brief,
                }),
                Ok(()),
                "{name}"
            );
        }
    }

    #[test]
    fn the_refusal_names_the_line_and_how_to_fix_it() {
        let refusal = check(&Case {
            kind: "task",
            brief: "Goal: fix it.\n  Then run `scripts/release.sh` now.\nDone.",
        })
        .unwrap_err()
        .to_string();
        assert!(
            refusal.contains("\"Then run `scripts/release.sh` now.\""),
            "names the line: {refusal}"
        );
        assert!(
            refusal.contains("backlog_edit") && refusal.contains("20000"),
            "says how the console fixes it: {refusal}"
        );
    }

    #[test]
    fn a_part_may_name_what_its_lead_was_allowed() {
        assert_eq!(
            check_part(
                "Then run `scripts/release.sh` once the user allows it.",
                &["scripts/release.sh"]
            ),
            Ok(()),
            "named in the brief"
        );
        assert_eq!(
            check_part("Never run `me-studio publish x`.", &[]),
            Ok(()),
            "forbidden names nothing"
        );
        assert_eq!(
            check_part_of_kind("task", "Never run `me-studio publish x`.", &[]),
            Ok(()),
            "a worktree part may forbid any"
        );
    }

    #[test]
    fn a_part_in_a_worktree_is_refused_even_what_its_lead_was_allowed() {
        assert!(
            matches!(
                check_part_of_kind(
                    "task",
                    "Run `scripts/release.sh v1`.",
                    &["scripts/release.sh"]
                ),
                Err(GoRefusal::NotMainOnly { .. })
            ),
            "publishing runs in the main checkout"
        );
    }

    #[test]
    fn a_part_naming_what_its_lead_was_not_allowed_is_refused() {
        let table: &[(&str, &str, &[&str])] = &[
            ("lead allowed nothing", "Run `scripts/release.sh`.", &[]),
            (
                "another command",
                "Run `me-studio publish x`.",
                &["scripts/release.sh"],
            ),
            (
                "one of two",
                "Run `scripts/release.sh`, then `me-studio publish x`.",
                &["scripts/release.sh"],
            ),
        ];
        for (name, brief, lead_allowed) in table {
            match check_part(brief, lead_allowed) {
                Err(GoRefusal::NotLeadAllowed(pattern)) => {
                    assert!(
                        !lead_allowed.contains(&pattern.as_str()),
                        "{name}: names the missing command, not {pattern}"
                    );
                }
                other => panic!("{name}: expected a lead refusal, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_worktree_task_naming_a_user_only_command_is_refused() {
        let table: &[(&str, Case, &[&str])] = &[
            (
                "in backticks",
                Case {
                    kind: "task",
                    brief: "Then run `scripts/studio-publish.sh me-sim upload`.",
                },
                &["publish"],
            ),
            (
                "in a fenced block",
                Case {
                    kind: "dashboard-fix",
                    brief: "Steps:\n\n```bash\ncd x && ./scripts/release.sh\n```\n",
                },
                &["dashboard", "library-import", "publish"],
            ),
        ];
        for (name, case, suggested) in table {
            match check(case) {
                Err(GoRefusal::NotMainOnly {
                    kind,
                    suggested: got,
                    ..
                }) => {
                    assert_eq!(kind, case.kind, "{name}: the kind");
                    assert_eq!(got, strings(suggested), "{name}: the suggested kinds");
                }
                other => panic!("{name}: expected a main-only refusal, got {other:?}"),
            }
        }
    }

    #[test]
    fn an_explorer_may_quote_a_user_only_command() {
        let brief =
            "Read how `scripts/release.sh` works.\n\n```bash\nme-studio publish list\n```\n";
        assert_eq!(
            check(&Case {
                kind: "explore",
                brief,
            }),
            Ok(()),
            "an explorer only reads"
        );
        assert!(
            matches!(
                check(&Case {
                    kind: "code",
                    brief,
                }),
                Err(GoRefusal::NotMainOnly { .. })
            ),
            "code is still refused"
        );
        assert!(
            matches!(
                check_part_of_kind("explore", brief, &[]),
                Err(GoRefusal::NotLeadAllowed(_))
            ),
            "a part's lead check stays first"
        );
    }

    #[test]
    fn the_refusal_names_the_kind_to_use() {
        let refusal = check(&Case {
            kind: "task",
            brief: "Run `scripts/studio-publish.sh me-sim upload`.",
        })
        .unwrap_err()
        .to_string();
        assert!(
            refusal.contains("`--kind publish --main`"),
            "names the kind: {refusal}"
        );
        assert!(
            refusal.contains("`scripts/studio-publish.sh`"),
            "names the command: {refusal}"
        );
    }

    #[test]
    fn a_project_without_main_only_kinds_is_told_to_add_one() {
        let project = ProjectName::new("demo").unwrap();
        let user_only = strings(&["scripts/release.sh"]);
        let refusal = check_go(&GoFacts {
            project: &project,
            main_only: &[],
            user_only: &user_only,
            user_only_except: &[],
            kind: "task",
            brief: "`scripts/release.sh`",
            lead_allowed: None,
        })
        .unwrap_err()
        .to_string();
        assert!(
            refusal.contains("demo has no main-only kind"),
            "says so: {refusal}"
        );
    }

    #[test]
    fn prose_and_other_commands_name_nothing() {
        let table: &[(&str, &str)] = &[
            (
                "prose",
                "The user publishes the video with studio-publish later.",
            ),
            (
                "another command",
                "Run `scripts/check.sh` and `cargo test`.",
            ),
            ("a longer program", "Run `scripts/release.sh.bak`."),
            ("no brief", ""),
        ];
        for (name, brief) in table {
            let checked = check(&Case {
                kind: "task",
                brief,
            });
            assert_eq!(checked, Ok(()), "{name}");
        }
    }
}
