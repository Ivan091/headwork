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

/// The short options of `gh` whose value is the next word, or the rest of the same word (`-fbody=hi`).
const SHORT_WITH_VALUE: &[char] = &['R', 'X', 'H', 'f', 'F', 'q', 't', 'p'];

/// The long options of `gh` whose value is the next word, or follows an `=`.
const LONG_WITH_VALUE: &[&str] = &[
    "repo",
    "hostname",
    "method",
    "header",
    "field",
    "raw-field",
    "jq",
    "template",
    "input",
    "cache",
    "preview",
];

#[derive(Debug, Default)]
struct Words {
    positional: Vec<String>,
    method: Option<String>,
    sends_fields: bool,
    comments_on_close: bool,
}

impl Words {
    fn option(&mut self, name: &str, value: &str) {
        match name {
            "X" | "method" => self.method = Some(value.to_ascii_uppercase()),
            "f" | "F" | "field" | "raw-field" | "input" => self.sends_fields = true,
            _ => {}
        }
    }

    fn of(args: &[&str]) -> Self {
        let mut found = Self::default();
        let mut pending: Option<String> = None;
        for arg in args {
            if let Some(name) = pending.take() {
                found.option(&name, arg);
            } else if let Some(long) = arg.strip_prefix("--") {
                let (name, inline) = long
                    .split_once('=')
                    .map_or((long, None), |(n, v)| (n, Some(v)));
                if name == "comment" {
                    found.comments_on_close = true;
                }
                if LONG_WITH_VALUE.contains(&name) {
                    match inline {
                        Some(value) => found.option(name, value),
                        None => pending = Some(name.to_owned()),
                    }
                }
            } else if let Some(short) = arg.strip_prefix('-').filter(|rest| !rest.is_empty()) {
                let mut chars = short.chars();
                let flag = chars.next().unwrap_or_default();
                if flag == 'c' {
                    found.comments_on_close = true;
                }
                if SHORT_WITH_VALUE.contains(&flag) {
                    let rest = chars.as_str();
                    if rest.is_empty() {
                        pending = Some(flag.to_string());
                    } else {
                        found.option(&flag.to_string(), rest.trim_start_matches('='));
                    }
                }
            } else {
                found.positional.push((*arg).to_owned());
            }
        }
        found
    }
}

fn posts_to_comments(words: &Words) -> bool {
    let Some(endpoint) = words.positional.get(1) else {
        return false;
    };
    let endpoint = endpoint
        .trim_matches('/')
        .split('?')
        .next()
        .unwrap_or_default();
    let on_comments = endpoint.ends_with("/comments")
        || endpoint.ends_with("/replies")
        || endpoint.ends_with("/reviews");
    let posting = words
        .method
        .as_deref()
        .map_or(words.sends_fields, |method| method == "POST");
    on_comments && posting
}

fn raw(args: &[&str]) -> Option<String> {
    let words = Words::of(args);
    let first = words.positional.first().map(String::as_str);
    let second = words.positional.get(1).map(String::as_str);
    match (first, second) {
        (Some("pr"), Some(sub @ ("comment" | "review"))) => Some(format!("`gh pr {sub}`")),
        (Some("issue"), Some("comment")) => Some("`gh issue comment`".to_owned()),
        (Some(kind @ ("pr" | "issue")), Some("close")) if words.comments_on_close => {
            Some(format!("`gh {kind} close --comment`"))
        }
        (Some("api"), _) => MUTATIONS
            .iter()
            .find(|mutation| args.iter().any(|arg| arg.contains(*mutation)))
            .map(|mutation| format!("the GraphQL mutation `{mutation}`"))
            .or_else(|| {
                posts_to_comments(&words).then(|| "a POST to a comments endpoint".to_owned())
            }),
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
