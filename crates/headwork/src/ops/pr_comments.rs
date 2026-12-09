//! Reading the comments the user leaves on a task's pull request (`docs/internals.md`, "PR comments"): the tick's
//! `pr_comments` stage. Shadow: it records and counts, and delivers nothing.

use std::collections::BTreeMap;

use anyhow::Result;
use headwork_adapters::git::{GitHost, PrComment};
use headwork_core::Actor;
use headwork_core::config::PrCommentsConfig;
use headwork_core::pr_comments::counting;
use headwork_store::{SeenComment, Store, TaskId};

/// What the stage could not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The `tick-error` key.
    pub key: String,
    /// The task it is about, when it is about one.
    pub task: Option<TaskId>,
    /// What went wrong.
    pub message: String,
}

/// What one run recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Polled {
    /// The reads that failed.
    pub failures: Vec<Failure>,
    /// The comments that were new and count.
    pub counted: usize,
}

/// The logins whose comments count: the configured ones, else the signed-in account's, asked of the host once and kept.
fn users(
    store: &mut Store,
    git: &dyn GitHost,
    config: &PrCommentsConfig,
) -> Result<Vec<String>, Failure> {
    let failed = |message: String| Failure {
        key: "pr-comments:user".to_owned(),
        task: None,
        message,
    };
    if !config.users.is_empty() {
        return Ok(config.users.clone());
    }
    if let Some(login) = store.gh_login().map_err(|e| failed(e.to_string()))? {
        return Ok(vec![login]);
    }
    let login = git.current_user().map_err(|e| failed(e.to_string()))?;
    let login = login.trim();
    if login.is_empty() {
        return Err(failed("the host named no signed-in account".to_owned()));
    }
    store
        .set_gh_login(login)
        .map_err(|e| failed(e.to_string()))?;
    Ok(vec![login.to_owned()])
}

/// Reads the comments of every pull request in the window and stores them.
///
/// The window is every open pull request and every merged or closed one within `after_merge_days`,
/// whatever its task's state. Each new comment that counts is logged as `pr-comment-seen`.
///
/// A pull request two tasks record is read once and stored under both. A failing read is a [`Failure`], and the rest
/// are still read.
///
/// # Errors
///
/// Fails when the store fails.
pub fn poll(
    store: &mut Store,
    git: &dyn GitHost,
    config: &PrCommentsConfig,
    actor: Actor,
) -> Result<Polled> {
    let mut polled = Polled::default();
    let prs = store.prs_to_poll(config.after_merge_days)?;
    if prs.is_empty() {
        return Ok(polled);
    }
    let users = match users(store, git, config) {
        Ok(users) => users,
        Err(failure) => {
            polled.failures.push(failure);
            return Ok(polled);
        }
    };
    let mut fetched: BTreeMap<String, Result<Vec<PrComment>, String>> = BTreeMap::new();
    for pr in prs {
        let read = fetched
            .entry(pr.url.clone())
            .or_insert_with(|| git.pr_comments(&pr.url).map_err(|error| error.to_string()));
        let comments = match read {
            Ok(comments) => comments,
            Err(message) => {
                polled.failures.push(Failure {
                    key: format!("pr-comments:{}:{}", pr.task.0, pr.url),
                    task: Some(pr.task),
                    message: message.clone(),
                });
                continue;
            }
        };
        for comment in comments.iter() {
            let own = store.comment_is_own(pr.pr_id, &comment.id)?;
            let verdict = counting(&comment.author, &comment.body, &users, own);
            let seen = SeenComment {
                gh_id: &comment.id,
                database_id: comment.database_id,
                kind: comment.kind,
                thread_id: comment.thread_id.as_deref(),
                resolved: comment.resolved,
                author: &comment.author,
                body: &comment.body,
                path: comment.path.as_deref(),
                line: comment.line,
                created_at: &comment.created_at,
                counting: verdict,
            };
            if store.record_pr_comment(pr.pr_id, &seen, actor)? {
                polled.counted += 1;
            }
        }
    }
    Ok(polled)
}
