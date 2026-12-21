//! Which comments on a task's pull request count as the user speaking (`docs/internals.md`, "PR comments").
//!
//! Pure: the author, the body and what headwork posted itself come in as arguments.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::TaskState;

/// The hidden marker every comment an agent posts through headwork ends with.
pub const AGENT_MARKER: &str = "<!-- headwork:agent -->";

/// The hidden marker with which the user addresses a comment to the task's agent, anywhere in its body.
pub const FOR_AGENT_MARKER: &str = "<!-- headwork:for-agent -->";

/// The event that records a counting comment was first seen.
pub const EVENT_PR_COMMENT_SEEN: &str = "pr-comment-seen";

/// The event that records a counting comment was delivered to the task's agent.
pub const EVENT_PR_COMMENT_DELIVERED: &str = "pr-comment-delivered";

/// The event that records the tick held a waiting counting comment back from a task's pane.
///
/// Its data: `comments` (the row ids),
/// `reason` (`state`, `no-session`, `session-ended`, `no-surface`, `busy`, `draft`, `no-prompt`) and `detail`.
pub const EVENT_PR_COMMENT_HELD: &str = "pr-comment-held";

/// The event that records the agent answered a counting comment.
pub const EVENT_PR_COMMENT_ANSWERED: &str = "pr-comment-answered";

/// The event that records the tick relaunched the session of an in-review task for its undelivered comments.
pub const EVENT_PR_COMMENT_RELAUNCH: &str = "pr-comment-relaunch";

/// The event that records a follow-up backlog item was filed for comments on a pull request of a closed task.
pub const EVENT_PR_COMMENT_FOLLOWUP: &str = "pr-comment-followup";

/// The event that records comments were handed to another task than their pull request's.
pub const EVENT_PR_COMMENT_ROUTED: &str = "pr-comment-routed";

/// The event that records a counting comment stopped holding the task: its reason is in the data.
pub const EVENT_PR_COMMENT_DISMISSED: &str = "pr-comment-dismissed";

/// The event that records an edit or an inherited address changed whether a stored comment counts.
///
/// Its data: `comment`, `from` and `to` (`counts` or the skip reason).
pub const EVENT_PR_COMMENT_RECOUNTED: &str = "pr-comment-recounted";

/// The event that records a gone or resolved comment came back and counts again.
pub const EVENT_PR_COMMENT_BACK: &str = "pr-comment-back";

/// The event that records a comment was missing from a complete read of its pull request.
pub const EVENT_PR_COMMENT_GONE: &str = "pr-comment-gone";

/// The start of the line the tick types into an idle pane to deliver a comment; `hook::prompt` knows it.
pub const TYPED_LINE_PREFIX: &str = "headwork: PR #";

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
    /// It is not addressed to the agent: no prefix, no [`FOR_AGENT_MARKER`], and nothing it inherits from.
    Unaddressed,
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
            Self::Unaddressed => Some("unaddressed"),
        }
    }
}

/// Whether `author` is a bot account: GitHub names every app's login with a `[bot]` suffix.
#[must_use]
pub fn is_bot(author: &str) -> bool {
    author.to_ascii_lowercase().ends_with("[bot]")
}

/// Whether `body` is addressed to the agent: it starts with one of `prefixes` (after leading whitespace, without regard
/// to case) or carries [`FOR_AGENT_MARKER`] anywhere.
#[must_use]
pub fn is_addressed(body: &str, prefixes: &[String]) -> bool {
    if body.contains(FOR_AGENT_MARKER) {
        return true;
    }
    let head = body.trim_start();
    prefixes.iter().any(|prefix| {
        head.get(..prefix.len())
            .is_some_and(|start| !prefix.is_empty() && start.eq_ignore_ascii_case(prefix))
    })
}

/// Whether a comment counts as the user's.
///
/// It does when headwork did not post it (`own` is false), its body does not carry [`AGENT_MARKER`], its author is no
/// bot, is one of `users` (logins compare without regard to case), and the comment is addressed to the agent: see
/// [`is_addressed`], or `inherited` from the thread or review it belongs to. The first reason that fails wins, in that
/// order.
#[must_use]
pub fn counting(
    author: &str,
    body: &str,
    users: &[String],
    own: bool,
    prefixes: &[String],
    inherited: bool,
) -> Counting {
    if own {
        Counting::Own
    } else if body.contains(AGENT_MARKER) {
        Counting::Marked
    } else if is_bot(author) {
        Counting::Bot
    } else if !users.iter().any(|user| user.eq_ignore_ascii_case(author)) {
        Counting::Stranger
    } else if inherited || is_addressed(body, prefixes) {
        Counting::Counts
    } else {
        Counting::Unaddressed
    }
}

/// What [`decide`] needs to know of one comment of a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommentFacts<'a> {
    /// The host's id of the comment.
    pub id: &'a str,
    /// The login of its author.
    pub author: &'a str,
    /// What it says.
    pub body: &'a str,
    /// Where on the pull request it sits.
    pub kind: CommentKind,
    /// The review thread it belongs to.
    pub thread_id: Option<&'a str>,
    /// The review a thread comment belongs to.
    pub review_id: Option<&'a str>,
    /// Whether headwork posted it itself.
    pub own: bool,
}

/// Decides each comment of a pull request, in the order it was read: whether it counts as the user speaking to the agent.
///
/// A review thread comment inherits the address of its thread when an earlier comment of the thread counts (an inherited
/// one included, so a chain of plain replies counts) or is headwork's own, and the address of its review when the review's
/// body counts. Conversation comments and review bodies never inherit.
#[must_use]
pub fn decide(
    comments: &[CommentFacts<'_>],
    users: &[String],
    prefixes: &[String],
) -> Vec<Counting> {
    let mut addressed_reviews: BTreeSet<&str> = BTreeSet::new();
    let mut open_threads: BTreeSet<&str> = BTreeSet::new();
    let mut verdicts = Vec::with_capacity(comments.len());
    for comment in comments {
        let inherits = comment.kind == CommentKind::Thread
            && (comment
                .thread_id
                .is_some_and(|thread| open_threads.contains(thread))
                || comment
                    .review_id
                    .is_some_and(|review| addressed_reviews.contains(review)));
        let verdict = counting(
            comment.author,
            comment.body,
            users,
            comment.own,
            prefixes,
            inherits,
        );
        if verdict == Counting::Counts && comment.kind == CommentKind::Review {
            addressed_reviews.insert(comment.id);
        }
        if let Some(thread) = comment.thread_id
            && (verdict == Counting::Counts || verdict == Counting::Own)
        {
            open_threads.insert(thread);
        }
        verdicts.push(verdict);
    }
    verdicts
}

/// Why a counting comment stopped holding its task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dismissal {
    /// It was deleted on the host: a complete read of its pull request lacks it.
    Gone,
    /// Its review thread is resolved.
    Resolved,
    /// The user dismissed it by hand.
    User,
}

impl Dismissal {
    /// The stored spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gone => "gone",
            Self::Resolved => "resolved",
            Self::User => "user",
        }
    }
}

impl fmt::Display for Dismissal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

/// A dismissal reason that is none of the known ones.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown dismissal `{0}`")]
pub struct UnknownDismissal(String);

impl FromStr for Dismissal {
    type Err = UnknownDismissal;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "gone" => Ok(Self::Gone),
            "resolved" => Ok(Self::Resolved),
            "user" => Ok(Self::User),
            other => Err(UnknownDismissal(other.to_owned())),
        }
    }
}

/// The channel that delivered a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeliveredVia {
    /// The Stop hook refused a stop with it.
    Stop,
    /// A `headwork wait` ended with exit 3 on it.
    Wait,
    /// The tick typed it as a line into the pane.
    Line,
}

impl DeliveredVia {
    /// The word the event log uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Wait => "wait",
            Self::Line => "line",
        }
    }
}

/// Whether a task in `state` has comments delivered to its session.
#[must_use]
pub const fn state_takes_comments(state: TaskState) -> bool {
    matches!(
        state,
        TaskState::Working | TaskState::InReview | TaskState::Merged
    )
}

/// Whether a task of `kind` in `state` has comments delivered to its session.
///
/// A working, in-review or merged task that is no review does. Every channel (the Stop hook, the wait, the typed line)
/// asks here.
#[must_use]
pub fn takes_comments(state: TaskState, kind: &str) -> bool {
    state_takes_comments(state) && kind != crate::REVIEW_KIND
}

/// The longest body, in characters, the line typed into a pane carries.
const TYPED_BODY_CHARS: usize = 600;

/// A counting comment as it is handed to the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delivered<'a> {
    /// The row of the comment, the id `pr_reply` takes.
    pub id: i64,
    /// The number of its pull request.
    pub pr: i64,
    /// The login of its author.
    pub author: &'a str,
    /// What it says.
    pub body: &'a str,
    /// The file it is on.
    pub path: Option<&'a str>,
    /// The line it is on.
    pub line: Option<i64>,
    /// The review thread it belongs to.
    pub thread: Option<&'a str>,
}

impl Delivered<'_> {
    fn place(&self) -> String {
        match (self.path, self.line) {
            (Some(path), Some(line)) => format!(" on {path}:{line}"),
            (Some(path), None) => format!(" on {path}"),
            (None, _) => String::new(),
        }
    }

    /// The comment over as many lines as it has: author, pull request, place, body, comment id and thread id.
    #[must_use]
    pub fn block(&self) -> String {
        let thread = self
            .thread
            .map_or_else(String::new, |thread| format!(", thread {thread}"));
        format!(
            "PR #{} comment from {}{} (pr_reply {}{thread}):\n{}",
            self.pr,
            self.author,
            self.place(),
            self.id,
            self.body.trim()
        )
    }

    /// The comment as one line for a pane: `headwork: PR #N comment from <user>: <body> (pr_reply <id>)`, the body on one
    /// line and cut at 600 characters.
    #[must_use]
    pub fn typed_line(&self) -> String {
        let flat = self.body.split_whitespace().collect::<Vec<_>>().join(" ");
        let body = if flat.chars().count() > TYPED_BODY_CHARS {
            let cut: String = flat.chars().take(TYPED_BODY_CHARS).collect();
            format!("{cut}...")
        } else {
            flat
        };
        let place = self.place().replacen(" on ", "[", 1);
        let place = if place.is_empty() {
            place
        } else {
            format!("{place}] ")
        };
        format!(
            "{TYPED_LINE_PREFIX}{} comment from {}: {place}{body} (pr_reply {})",
            self.pr, self.author, self.id
        )
    }
}

/// Whether a prompt is a line the tick typed to deliver a comment, not the user's own words.
#[must_use]
pub fn is_typed_line(prompt: &str) -> bool {
    prompt.trim_start().starts_with(TYPED_LINE_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment() -> Delivered<'static> {
        Delivered {
            id: 7,
            pr: 12,
            author: "Ivan091",
            body: "rename this\nand that",
            path: Some("src/a.rs"),
            line: Some(4),
            thread: Some("PRRT_x"),
        }
    }

    #[test]
    fn a_delivery_names_who_where_and_how_to_answer() {
        let block = comment().block();
        for part in [
            "PR #12",
            "Ivan091",
            "src/a.rs:4",
            "rename this\nand that",
            "pr_reply 7",
            "PRRT_x",
        ] {
            assert!(block.contains(part), "{part}: {block}");
        }
    }

    #[test]
    fn the_typed_line_is_one_line_with_the_recognised_prefix() {
        let line = comment().typed_line();
        assert!(!line.contains('\n'), "{line}");
        assert!(line.ends_with("(pr_reply 7)"), "{line}");
        assert!(is_typed_line(&line), "{line}");
        assert!(!is_typed_line("please rename this"));
        let long = Delivered {
            body: &"x ".repeat(2000),
            ..comment()
        };
        assert!(long.typed_line().chars().count() < 900);
    }

    fn users() -> Vec<String> {
        vec!["Ivan091".to_owned()]
    }

    fn prefixes() -> Vec<String> {
        vec!["agent:".to_owned()]
    }

    fn count(author: &str, body: &str, own: bool, inherited: bool) -> Counting {
        counting(author, body, &users(), own, &prefixes(), inherited)
    }

    #[test]
    fn a_comment_counts_by_who_wrote_it_and_what_it_carries() {
        let marked = format!("agent: fixed\n{AGENT_MARKER}");
        let table = [
            (
                "Ivan091",
                "agent: please rename this",
                false,
                Counting::Counts,
            ),
            ("Ivan091", "Agent: capitals", false, Counting::Counts),
            (
                "ivan091",
                "  \n agent: login case and space",
                false,
                Counting::Counts,
            ),
            ("Ivan091", "agent:", false, Counting::Counts),
            (
                "Ivan091",
                "see this\n<!-- headwork:for-agent -->",
                false,
                Counting::Counts,
            ),
            (
                "Ivan091",
                "please rename this",
                false,
                Counting::Unaddressed,
            ),
            ("Ivan091", "", false, Counting::Unaddressed),
            (
                "Ivan091",
                "note agent: mid body",
                false,
                Counting::Unaddressed,
            ),
            ("Ivan091", "> agent: quoted", false, Counting::Unaddressed),
            ("Ivan091", "agentic: no", false, Counting::Unaddressed),
            ("Ivan091", "agents: no", false, Counting::Unaddressed),
            ("Ivan091", marked.as_str(), false, Counting::Marked),
            ("Ivan091", "posted by headwork", true, Counting::Own),
            ("Ivan091", marked.as_str(), true, Counting::Own),
            ("dependabot[bot]", "agent: bump", false, Counting::Bot),
            (
                "Ivan091[bot]",
                "agent: an app named like the user",
                false,
                Counting::Bot,
            ),
            ("someone", "agent: drive-by", false, Counting::Stranger),
            ("ghost", "deleted account", false, Counting::Stranger),
        ];
        for (author, body, own, want) in table {
            assert_eq!(count(author, body, own, false), want, "{author}: {body}");
        }
    }

    #[test]
    fn an_inherited_comment_counts_without_an_address() {
        assert_eq!(
            count("Ivan091", "plain reply", false, true),
            Counting::Counts
        );
        assert_eq!(
            count("someone", "plain reply", false, true),
            Counting::Stranger
        );
        assert_eq!(count("Ivan091", "plain reply", true, true), Counting::Own);
    }

    #[test]
    fn the_prefixes_are_configurable() {
        let custom = vec!["bot,".to_owned(), "HW:".to_owned()];
        let verdict = |body| counting("Ivan091", body, &users(), false, &custom, false);
        assert_eq!(verdict("hw: do it"), Counting::Counts);
        assert_eq!(verdict("Bot, do it"), Counting::Counts);
        assert_eq!(verdict("agent: do it"), Counting::Unaddressed);
        let none = counting("Ivan091", "agent: x", &users(), false, &[], false);
        assert_eq!(none, Counting::Unaddressed);
        let marker = counting("Ivan091", FOR_AGENT_MARKER, &users(), false, &[], false);
        assert_eq!(marker, Counting::Counts);
    }

    #[test]
    fn a_multibyte_body_never_panics_the_prefix_check() {
        assert_eq!(
            count("Ivan091", "ааа agent:", false, false),
            Counting::Unaddressed
        );
        assert_eq!(
            count("Ivan091", "ag€nt:", false, false),
            Counting::Unaddressed
        );
    }

    #[test]
    fn no_configured_user_counts_nobody() {
        assert_eq!(
            counting("Ivan091", "agent: hi", &[], false, &prefixes(), false),
            Counting::Stranger
        );
    }

    #[test]
    fn only_a_counting_comment_has_no_skip_reason() {
        for counts in [
            Counting::Counts,
            Counting::Own,
            Counting::Marked,
            Counting::Bot,
            Counting::Stranger,
            Counting::Unaddressed,
        ] {
            assert_eq!(
                counts.skip_reason().is_none(),
                counts == Counting::Counts,
                "{counts:?}"
            );
        }
        assert_eq!(Counting::Unaddressed.skip_reason(), Some("unaddressed"));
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

#[cfg(test)]
mod decide_tests {
    use super::*;

    fn users() -> Vec<String> {
        vec!["me".to_owned()]
    }

    fn prefixes() -> Vec<String> {
        vec!["agent:".to_owned()]
    }

    const fn remark(
        id: &'static str,
        author: &'static str,
        body: &'static str,
    ) -> CommentFacts<'static> {
        CommentFacts {
            id,
            author,
            body,
            kind: CommentKind::Issue,
            thread_id: None,
            review_id: None,
            own: false,
        }
    }

    const fn inline(
        id: &'static str,
        author: &'static str,
        body: &'static str,
        thread: &'static str,
        review: &'static str,
    ) -> CommentFacts<'static> {
        CommentFacts {
            kind: CommentKind::Thread,
            thread_id: Some(thread),
            review_id: Some(review),
            ..remark(id, author, body)
        }
    }

    const fn review(id: &'static str, body: &'static str) -> CommentFacts<'static> {
        CommentFacts {
            kind: CommentKind::Review,
            ..remark(id, "me", body)
        }
    }

    const fn own(facts: CommentFacts<'static>) -> CommentFacts<'static> {
        CommentFacts { own: true, ..facts }
    }

    fn decided(comments: &[CommentFacts<'_>]) -> Vec<Counting> {
        decide(comments, &users(), &prefixes())
    }

    #[test]
    fn an_addressed_root_makes_plain_replies_count_in_a_chain() {
        let verdicts = decided(&[
            review("R1", ""),
            inline("C1", "me", "agent: fix this", "T", "R1"),
            inline("C2", "me", "and this", "T", "R1"),
            inline("C3", "me", "thanks", "T", "R1"),
        ]);
        assert_eq!(verdicts[1..], [Counting::Counts; 3]);
    }

    #[test]
    fn an_own_reply_makes_later_plain_replies_count() {
        let verdicts = decided(&[
            inline("C1", "me", "plain root", "T", "R1"),
            own(inline("C2", "me", "agent reply", "T", "R1")),
            inline("C3", "me", "plain answer", "T", "R1"),
        ]);
        assert_eq!(
            verdicts,
            [Counting::Unaddressed, Counting::Own, Counting::Counts]
        );
    }

    #[test]
    fn a_thread_of_teammates_and_plain_replies_stays_unaddressed() {
        let verdicts = decided(&[
            inline("C1", "mate", "agent: not yours", "T", "R1"),
            inline("C2", "me", "plain", "T", "R1"),
            inline("C3", "me", "plain again", "T", "R1"),
        ]);
        assert_eq!(
            verdicts,
            [
                Counting::Stranger,
                Counting::Unaddressed,
                Counting::Unaddressed
            ]
        );
    }

    #[test]
    fn an_addressed_review_body_makes_its_inline_comments_count() {
        let verdicts = decided(&[
            review("R1", "agent: please go through these"),
            inline("C1", "me", "this one", "T1", "R1"),
            inline("C2", "me", "that one", "T2", "R1"),
            inline("C3", "me", "another review", "T3", "R2"),
        ]);
        assert_eq!(
            verdicts,
            [
                Counting::Counts,
                Counting::Counts,
                Counting::Counts,
                Counting::Unaddressed
            ]
        );
    }

    #[test]
    fn an_addressed_inline_comment_under_a_plain_review_counts_on_its_own() {
        let verdicts = decided(&[
            review("R1", "a review"),
            inline("C1", "me", "agent: this one", "T1", "R1"),
            inline("C2", "me", "plain", "T2", "R1"),
        ]);
        assert_eq!(
            verdicts,
            [
                Counting::Unaddressed,
                Counting::Counts,
                Counting::Unaddressed
            ]
        );
    }

    #[test]
    fn a_plain_conversation_comment_after_an_addressed_one_stays_unaddressed() {
        let verdicts = decided(&[
            remark("I1", "me", "agent: do it"),
            remark("I2", "me", "and also"),
        ]);
        assert_eq!(verdicts, [Counting::Counts, Counting::Unaddressed]);
    }

    #[test]
    fn a_conversation_reply_to_an_agent_post_does_not_inherit() {
        let verdicts = decided(&[
            own(remark("I1", "me", "posted by headwork")),
            remark("I2", "me", "thanks"),
        ]);
        assert_eq!(verdicts, [Counting::Own, Counting::Unaddressed]);
    }
}
