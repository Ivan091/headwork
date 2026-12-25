//! What headwork asks the user about a task it cannot bring back or finish by itself (`docs/operations.md`, "Questions of
//! headwork's own").
//!
//! Pure: the tick's `needs_you` stage finds a [`Trouble`] per task, keeps one ask open for it, and `ops::needs_you` carries the
//! picked [`Choice`] out. The ask's topic names the trouble, so the same trouble is never asked about twice.

use std::fmt::Write as _;

use crate::digest::shorten;
use crate::lifecycle::Refusal;

/// The start of the topic of every ask of this kind.
pub const TOPIC_PREFIX: &str = "needs-you:";

/// Seconds an interrupted task is left alone before it is reopened or asked about, so a session that is alive can say so.
pub const SETTLE_S: u64 = 60;

/// A session lost within this many seconds of the task's last reopening is not reopened again.
pub const LOST_AGAIN_S: u64 = 3600;

/// Seconds a closing task may keep a process before the user is asked.
pub const CLOSE_STUCK_S: u64 = 600;

/// Seconds any other standstill or error lasts before the user is asked.
pub const LASTING_S: u64 = 3600;

/// Seconds after which a question answered with [`Choice::Tomorrow`] is asked again.
pub const TOMORROW_S: u64 = 24 * 3600;

const DETAIL_LIMIT: usize = 200;
const RECAP_LIMIT: usize = 120;

/// Why headwork asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The task's session could not be started, the second try included.
    NotStarted,
    /// The session was lost and cannot be reopened.
    CannotReopen,
    /// The session was lost again within [`LOST_AGAIN_S`] of its last reopening.
    LostAgain,
    /// The session ended and headwork had not asked it to.
    Ended,
    /// The session left when headwork asked it to, yet the task is still open after [`LASTING_S`].
    LeftOpen,
    /// The task is closing and does not get there.
    CloseStuck,
    /// The task is finished and its checked close is refused.
    CloseRefused,
    /// The tick has met the same error for [`LASTING_S`].
    Error,
}

impl Reason {
    /// Every reason.
    pub const ALL: [Self; 8] = [
        Self::NotStarted,
        Self::CannotReopen,
        Self::LostAgain,
        Self::Ended,
        Self::LeftOpen,
        Self::CloseStuck,
        Self::CloseRefused,
        Self::Error,
    ];

    /// The word in the topic.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::NotStarted => "not-started",
            Self::CannotReopen => "cannot-reopen",
            Self::LostAgain => "lost-again",
            Self::Ended => "ended",
            Self::LeftOpen => "left-open",
            Self::CloseStuck => "close-stuck",
            Self::CloseRefused => "close-refused",
            Self::Error => "error",
        }
    }
}

/// What the ask's topic says: the reason and the mark of the one situation it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topic {
    /// Why.
    pub reason: Reason,
    /// The event that moved the task to the state it is stuck in. For [`Reason::Error`] the findings of the error: one for an
    /// error of one task or place, every one met when it was asked for an error of a whole stage. Never empty.
    pub marks: Vec<i64>,
}

impl Topic {
    /// The topic as the ask stores it.
    #[must_use]
    pub fn text(&self) -> String {
        let marks: Vec<String> = self.marks.iter().map(i64::to_string).collect();
        format!("{TOPIC_PREFIX}{}:{}", self.reason.word(), marks.join(","))
    }

    /// Whether the topic is about an error a whole stage meets.
    #[must_use]
    pub const fn is_stage_wide(&self) -> bool {
        self.marks.len() > 1
    }

    /// Reads a stored topic; `None` for any other ask's.
    #[must_use]
    pub fn parse(topic: &str) -> Option<Self> {
        let (word, marks) = topic.strip_prefix(TOPIC_PREFIX)?.rsplit_once(':')?;
        let reason = Reason::ALL
            .into_iter()
            .find(|reason| reason.word() == word)?;
        Some(Self {
            reason,
            marks: marks
                .split(',')
                .map(str::parse)
                .collect::<Result<_, _>>()
                .ok()?,
        })
    }
}

/// An answer headwork can carry out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// A new session of the same task, from its brief and recap.
    Reopen,
    /// The task's backlog item starts again in a new task.
    StartAgain,
    /// The task is closed as it is.
    Close,
    /// What still runs of a closing task is ended and the close is run once more.
    EndAndClose,
    /// Nothing; headwork does not ask about this again.
    Leave,
    /// Nothing; headwork asks again after [`TOMORROW_S`] when it still stands.
    Tomorrow,
}

const RECOMMENDED: &str = " (Recommended)";

impl Choice {
    /// Every choice.
    pub const ALL: [Self; 6] = [
        Self::Reopen,
        Self::StartAgain,
        Self::Close,
        Self::EndAndClose,
        Self::Leave,
        Self::Tomorrow,
    ];

    /// The option as the user reads it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Reopen => "Reopen it",
            Self::StartAgain => "Start it again",
            Self::Close => "Close it",
            Self::EndAndClose => "End what still runs and close it",
            Self::Leave => "Leave it",
            Self::Tomorrow => "Ask me again tomorrow",
        }
    }

    /// The choice a stored option or answer names.
    #[must_use]
    pub fn of(option: &str) -> Option<Self> {
        let option = option.strip_suffix(RECOMMENDED).unwrap_or(option);
        Self::ALL
            .into_iter()
            .find(|choice| choice.label() == option)
    }
}

/// The options of an ask with these choices, the first one recommended.
#[must_use]
pub fn options(choices: &[Choice]) -> Vec<String> {
    choices
        .iter()
        .enumerate()
        .map(|(index, choice)| {
            let mark = if index == 0 { RECOMMENDED } else { "" };
            format!("{}{mark}", choice.label())
        })
        .collect()
}

/// One situation headwork cannot get out of by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trouble {
    /// Which one it is.
    pub topic: Topic,
    /// The error or the refusal, when there is one.
    pub detail: Option<String>,
    /// Minutes it has lasted; said only of a stuck close and an error.
    pub minutes: u64,
    /// What the user may pick, the recommended one first.
    pub choices: Vec<Choice>,
}

impl Trouble {
    /// The question: what happened to `who` and, when there is one, the last line of its recap.
    #[must_use]
    pub fn question(&self, who: &str, last: Option<&str>) -> String {
        let detail = self
            .detail
            .as_deref()
            .map(|detail| shorten(detail, DETAIL_LIMIT))
            .filter(|detail| !detail.is_empty());
        let because = detail
            .as_deref()
            .map_or_else(String::new, |detail| format!(": {detail}"));
        let minutes = self.minutes;
        let mut text = match self.topic.reason {
            Reason::NotStarted => format!("{who} could not be started{because}"),
            Reason::CannotReopen => format!("{who} was lost and cannot be reopened{because}"),
            Reason::LostAgain => {
                format!("{who} was lost again within an hour of its last reopening")
            }
            Reason::Ended => {
                format!("The session of {who} ended, and headwork had not asked it to")
            }
            Reason::LeftOpen => format!("The session of {who} is over and the task is still open"),
            Reason::CloseStuck => {
                format!("{who} has been closing for {minutes} min and does not finish{because}")
            }
            Reason::CloseRefused => format!("{who} is finished but cannot be closed{because}"),
            Reason::Error => format!("{who} has met the same error for {minutes} min{because}"),
        };
        if !text.ends_with('.') {
            text.push('.');
        }
        if let Some(last) = last {
            let _ = write!(text, " Last: \"{}\".", shorten(last, RECAP_LIMIT));
        }
        text.push_str(" What should headwork do?");
        text
    }
}

/// The last line of a recap that says something: no heading, no blank line, its list mark cut off.
#[must_use]
pub fn last_line(recap: &str) -> Option<&str> {
    recap
        .lines()
        .rev()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.trim_start_matches(['-', '*', ' ']))
        .find(|line| !line.is_empty())
}

/// Who can settle a refused checked close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettledBy {
    /// Something that runs or waits elsewhere and ends: a job, a part, an ask that is open already.
    Itself,
    /// The task's own session, as long as it has one: a report, an analysis, its pull request.
    Session,
    /// Only the user.
    User,
}

/// Who settles `refusal`. The user is asked about [`SettledBy::User`], and about [`SettledBy::Session`] once the session is
/// over.
#[must_use]
pub const fn settled_by(refusal: &Refusal) -> SettledBy {
    match refusal {
        Refusal::RunningJob | Refusal::LeadPartsLive { .. } | Refusal::OpenAsk => SettledBy::Itself,
        Refusal::LeadCloseUnasked | Refusal::KeepTask => SettledBy::User,
        Refusal::WrongState { .. }
        | Refusal::AnalysisUnfinished
        | Refusal::MainOnlyKindBusy
        | Refusal::DependencyNotMerged
        | Refusal::DependencyNotInstalled
        | Refusal::DependencyGone
        | Refusal::Held(_)
        | Refusal::FableNotAllowed
        | Refusal::MachineMode(_)
        | Refusal::DispatchPaused
        | Refusal::SessionMismatch
        | Refusal::LauncherDead
        | Refusal::RepoNotAllowed
        | Refusal::HumanMergeOnly
        | Refusal::ReportMissing
        | Refusal::PrOpen
        | Refusal::PrMerged
        | Refusal::PaneOpen
        | Refusal::ProcessesAlive
        | Refusal::WorktreePresent
        | Refusal::NoHandoff => SettledBy::Session,
    }
}

/// The line typed into the newest desk. It starts with `headwork: `, so the hook never takes it for the user's own words.
#[must_use]
pub fn desk_line(asks: &[i64]) -> String {
    let ids = asks
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "headwork: a question of headwork's own waits on the user (ask {ids}). Look in `inbox`, put it to the user with \
         AskUserQuestion and pass the pick on with `answer`."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quiet::is_headwork_line;

    fn trouble(reason: Reason, detail: Option<&str>) -> Trouble {
        Trouble {
            topic: Topic {
                reason,
                marks: vec![7],
            },
            detail: detail.map(str::to_owned),
            minutes: 61,
            choices: vec![Choice::Reopen, Choice::Close, Choice::Leave],
        }
    }

    #[test]
    fn a_topic_reads_back_and_no_other_topic_does() {
        for reason in Reason::ALL {
            for marks in [vec![42], vec![3, 5, 8]] {
                let topic = Topic { reason, marks };
                assert_eq!(Topic::parse(&topic.text()), Some(topic), "{reason:?}");
            }
        }
        for other in [
            "worktree",
            "trust",
            "needs-you:ended",
            "needs-you:x:1",
            "needs-you:error:",
        ] {
            assert_eq!(Topic::parse(other), None, "{other}");
        }
    }

    #[test]
    fn a_choice_reads_back_from_its_option() {
        for choice in Choice::ALL {
            for option in options(&[choice, choice]) {
                assert_eq!(Choice::of(&option), Some(choice), "{option}");
            }
        }
        assert_eq!(Choice::of("Delete it"), None, "another ask's option");
    }

    #[test]
    fn a_question_names_the_task_what_happened_and_its_last_line() {
        let cases = [
            (
                trouble(Reason::LostAgain, None),
                "demo-sand was lost again within an hour of its last reopening. Last: \"run 12 of 20\". What should headwork do?",
            ),
            (
                trouble(Reason::NotStarted, Some("no pane\nat all")),
                "demo-sand could not be started: no pane... Last: \"run 12 of 20\". What should headwork do?",
            ),
            (
                trouble(Reason::Error, Some("disk gone")),
                "demo-sand has met the same error for 61 min: disk gone. Last: \"run 12 of 20\". What should headwork do?",
            ),
        ];
        for (trouble, text) in cases {
            assert_eq!(trouble.question("demo-sand", Some("run 12 of 20")), text);
        }
        for reason in Reason::ALL {
            let text = trouble(reason, None).question("demo-sand", None);
            assert!(text.contains("demo-sand"), "{text}");
            assert!(text.lines().count() == 1, "{text}");
        }
    }

    #[test]
    fn the_last_line_skips_headings_blanks_and_list_marks() {
        let recap = "# Recap\n\n- done: a\n- next: run 12 of 20\n\n## Links\n";
        assert_eq!(last_line(recap), Some("next: run 12 of 20"));
        assert_eq!(last_line("# Only a heading\n\n"), None);
    }

    #[test]
    fn the_desk_line_is_no_prompt_of_the_users() {
        let line = desk_line(&[3, 5]);
        assert!(is_headwork_line(&line), "{line}");
        assert!(line.contains("ask 3, 5"), "{line}");
        assert_eq!(line.lines().count(), 1, "one line");
    }

    #[test]
    fn a_refusal_is_settled_by_what_can_end_it() {
        for (refusal, by) in [
            (Refusal::OpenAsk, SettledBy::Itself),
            (Refusal::RunningJob, SettledBy::Itself),
            (Refusal::LeadPartsLive { live: 1 }, SettledBy::Itself),
            (Refusal::ReportMissing, SettledBy::Session),
            (Refusal::PrOpen, SettledBy::Session),
            (Refusal::LeadCloseUnasked, SettledBy::User),
        ] {
            assert_eq!(settled_by(&refusal), by, "{refusal}");
        }
    }
}
