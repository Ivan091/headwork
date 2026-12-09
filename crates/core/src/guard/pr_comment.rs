//! The rule `pr-comment-raw`: a worker answers a comment on a pull request with the `pr_reply` tool, never with raw `gh`.
//!
//! A raw post carries no `<!-- headwork:agent -->` marker and its id is not recorded as headwork's own, so the tick would
//! read it as the user's comment and the agent would answer itself. A thread is resolved by the user alone.

use super::shell::SimpleCommand;
use super::{Decision, RuleId};

/// The GraphQL mutations that post a comment or settle a review thread.
const MUTATIONS: &[&str] = &[
    "addPullRequestReviewComment",
    "addPullRequestReviewThreadReply",
    "addPullRequestReview",
    "addComment",
    "resolveReviewThread",
    "unresolveReviewThread",
];

/// The `gh` options whose next word is their value, so it is not a subcommand.
const VALUE_FLAGS: &[&str] = &["-R", "--repo", "--hostname"];

/// The `gh` options of `gh api` that send fields, which makes the request a POST unless a method says otherwise.
const FIELD_FLAGS: &[&str] = &["-f", "-F", "--field", "--raw-field", "--input"];

fn positional(args: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    let mut skip = false;
    for arg in args {
        if skip {
            skip = false;
        } else if VALUE_FLAGS.contains(arg) {
            skip = true;
        } else if !arg.starts_with('-') {
            found.push((*arg).to_owned());
        }
    }
    found
}

fn method(args: &[&str]) -> Option<String> {
    let mut found = None;
    let mut next = false;
    for arg in args {
        if next {
            found = Some(arg.to_ascii_uppercase());
            next = false;
        } else if matches!(*arg, "-X" | "--method") {
            next = true;
        } else if let Some(value) = arg
            .strip_prefix("--method=")
            .or_else(|| arg.strip_prefix("-X").filter(|value| !value.is_empty()))
        {
            found = Some(value.to_ascii_uppercase());
        }
    }
    found
}

fn posts_to_comments(args: &[&str]) -> bool {
    let words = positional(args);
    let Some(endpoint) = words.get(1) else {
        return false;
    };
    let endpoint = endpoint
        .trim_matches('/')
        .split('?')
        .next()
        .unwrap_or_default();
    let on_comments = endpoint.ends_with("/comments") || endpoint.ends_with("/replies");
    let sends_fields = args.iter().any(|arg| FIELD_FLAGS.contains(arg));
    let posting = method(args).map_or(sends_fields, |method| method == "POST");
    on_comments && posting
}

fn raw(args: &[&str]) -> Option<String> {
    let words = positional(args);
    match words.first().map(String::as_str) {
        Some("pr") => match words.get(1).map(String::as_str) {
            Some(sub @ ("comment" | "review")) => Some(format!("`gh pr {sub}`")),
            Some(_) | None => None,
        },
        Some("api") => {
            let mutation = MUTATIONS
                .iter()
                .find(|mutation| args.iter().any(|arg| arg.contains(*mutation)));
            mutation
                .map(|mutation| format!("the GraphQL mutation `{mutation}`"))
                .or_else(|| {
                    posts_to_comments(args).then(|| "a POST to a comments endpoint".to_owned())
                })
        }
        _ => None,
    }
}

/// The refusal of a `gh` command that posts a comment or review, or resolves a thread, bypassing `pr_reply`.
pub(super) fn check_pr_comment_raw(command: &SimpleCommand) -> Option<Decision> {
    if command.program_name() != "gh" {
        return None;
    }
    let args: Vec<&str> = command.args().iter().map(String::as_str).collect();
    let what = raw(&args)?;
    Some(Decision::deny(
        RuleId::PrCommentRaw,
        format!(
            "{what} posts on a pull request outside headwork's loop guard: answer a comment of the user's with the \
             `pr_reply` tool (it adds the marker and records the reply), and never resolve a thread, the user does"
        ),
    ))
}
