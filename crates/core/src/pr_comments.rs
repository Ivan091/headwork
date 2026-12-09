//! Which comments on a task's pull request count as the user speaking (`docs/internals.md`, "PR comments").
//!
//! Pure: the author, the body and what headwork posted itself come in as arguments.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// The hidden marker every comment an agent posts through headwork ends with.
pub const AGENT_MARKER: &str = "<!-- headwork:agent -->";

/// The event that records a counting comment was first seen.
pub const EVENT_PR_COMMENT_SEEN: &str = "pr-comment-seen";

/// Where on the pull request a comment sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommentKind {
    /// A comment in the pull request's conversation.
    Issue,
    /// The body of a review.
    Review,
    /// A comment in a review thread on a file.
    Thread,
}

impl CommentKind {
    /// The stored spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Issue => "issue",
            Self::Review => "review",
            Self::Thread => "thread",
        }
    }
}

impl fmt::Display for CommentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

/// A comment kind that is none of the known ones.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown comment kind `{0}`")]
pub struct UnknownCommentKind(String);

impl FromStr for CommentKind {
    type Err = UnknownCommentKind;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "issue" => Ok(Self::Issue),
            "review" => Ok(Self::Review),
            "thread" => Ok(Self::Thread),
            other => Err(UnknownCommentKind(other.to_owned())),
        }
    }
}

/// Where a counting comment stands with the task's agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommentState {
    /// Seen, not yet delivered to the agent.
    New,
    /// Delivered to the agent, not yet answered.
    Delivered,
    /// The agent answered it.
    Answered,
}

impl CommentState {
    /// The word the board, `item_show` and the ticket page use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Delivered => "delivered",
            Self::Answered => "answered",
        }
    }

    /// The state of a comment from the times it was delivered and answered; an answer outranks a delivery.
    #[must_use]
    pub const fn of(delivered: bool, answered: bool) -> Self {
        if answered {
            Self::Answered
        } else if delivered {
            Self::Delivered
        } else {
            Self::New
        }
    }
}

impl fmt::Display for CommentState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

/// Why a comment does not count, or that it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Counting {
    /// The user's comment: it is delivered to the task's agent.
    Counts,
    /// Headwork posted it itself (its id is stored as own).
    Own,
    /// It carries [`AGENT_MARKER`].
    Marked,
    /// Its author is a bot.
    Bot,
    /// Its author is not one of the configured users.
    Stranger,
}

impl Counting {
    /// The reason a comment is skipped, as stored; none for a comment that counts.
    #[must_use]
    pub const fn skip_reason(self) -> Option<&'static str> {
        match self {
            Self::Counts => None,
            Self::Own => Some("own"),
            Self::Marked => Some("marked"),
            Self::Bot => Some("bot"),
            Self::Stranger => Some("stranger"),
        }
    }
}

/// Whether `author` is a bot account: GitHub names every app's login with a `[bot]` suffix.
#[must_use]
pub fn is_bot(author: &str) -> bool {
    author.to_ascii_lowercase().ends_with("[bot]")
}

/// Whether a comment counts as the user's.
///
/// It does when headwork did not post it (`own` is false), its body does not carry [`AGENT_MARKER`], its author is no
/// bot and is one of `users` (logins compare without regard to case). The first reason that fails wins, in that order.
#[must_use]
pub fn counting(author: &str, body: &str, users: &[String], own: bool) -> Counting {
    if own {
        Counting::Own
    } else if body.contains(AGENT_MARKER) {
        Counting::Marked
    } else if is_bot(author) {
        Counting::Bot
    } else if users.iter().any(|user| user.eq_ignore_ascii_case(author)) {
        Counting::Counts
    } else {
        Counting::Stranger
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn users() -> Vec<String> {
        vec!["Ivan091".to_owned()]
    }

    #[test]
    fn a_comment_counts_by_who_wrote_it_and_what_it_carries() {
        let marked = format!("fixed\n{AGENT_MARKER}");
        let table = [
            ("Ivan091", "please rename this", false, Counting::Counts),
            (
                "ivan091",
                "login case does not matter",
                false,
                Counting::Counts,
            ),
            (
                "Ivan091",
                "an empty body is still a comment",
                false,
                Counting::Counts,
            ),
            ("Ivan091", marked.as_str(), false, Counting::Marked),
            (
                "Ivan091",
                "posted by headwork, marker edited away",
                true,
                Counting::Own,
            ),
            ("Ivan091", marked.as_str(), true, Counting::Own),
            ("dependabot[bot]", "bump", false, Counting::Bot),
            (
                "Ivan091[bot]",
                "an app named like the user",
                false,
                Counting::Bot,
            ),
            ("someone", "drive-by", false, Counting::Stranger),
            ("ghost", "deleted account", false, Counting::Stranger),
        ];
        for (author, body, own, want) in table {
            assert_eq!(
                counting(author, body, &users(), own),
                want,
                "{author}: {body}"
            );
        }
    }

    #[test]
    fn no_configured_user_counts_nobody() {
        assert_eq!(counting("Ivan091", "hi", &[], false), Counting::Stranger);
    }

    #[test]
    fn only_a_counting_comment_has_no_skip_reason() {
        for counts in [
            Counting::Counts,
            Counting::Own,
            Counting::Marked,
            Counting::Bot,
            Counting::Stranger,
        ] {
            assert_eq!(
                counts.skip_reason().is_none(),
                counts == Counting::Counts,
                "{counts:?}"
            );
        }
    }

    #[test]
    fn an_answer_outranks_a_delivery() {
        let table = [
            (false, false, CommentState::New),
            (true, false, CommentState::Delivered),
            (true, true, CommentState::Answered),
            (false, true, CommentState::Answered),
        ];
        for (delivered, answered, want) in table {
            assert_eq!(CommentState::of(delivered, answered), want);
        }
    }
    #[test]
    fn a_kind_reads_back_from_its_stored_spelling() {
        for kind in [CommentKind::Issue, CommentKind::Review, CommentKind::Thread] {
            assert_eq!(kind.as_str().parse::<CommentKind>(), Ok(kind));
        }
        assert!("other".parse::<CommentKind>().is_err());
    }
}
