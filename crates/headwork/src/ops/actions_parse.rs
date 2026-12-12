//! Reads a request into a [`WriteAction`] or an [`Action`]: the JSON body of each write, its limits and its refusals.
//!
//! The dashboard's server parses what a browser posts, and the console's tools parse the body they build for the
//! same route, so a write passes the same checks whoever asks. Pure: nothing here reads a store, a file or a socket.

use headwork_core::backlog::{BacklogDate, BacklogOwner, BlockReason, check_scene, parse_scene};
use headwork_core::{CloseMode, Effort, MergeMode, Model};
use headwork_store::{BacklogEdit, ItemPlan};
use serde::Deserialize;

use super::actions::{Action, ActionPath, ItemVerb, WriteAction, WritePath};

/// The most ids one analyze or cancel takes.
pub const IDS_MAX: usize = 100;

/// The longest note, reason or answer, in characters.
pub const NOTE_MAX: usize = 2000;

/// The most answers one re-analysis takes.
pub const ANSWERS_MAX: usize = 20;

/// The most note lines one added item takes.
pub const NOTES_MAX: usize = 20;

/// The shortest park deadline the dashboard takes, in seconds.
pub const PARK_DEADLINE_MIN: u64 = 30;

/// The longest park deadline the dashboard takes, in seconds.
pub const PARK_DEADLINE_MAX: u64 = 3600;

/// A refused or failed write: its HTTP status and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// The HTTP status.
    pub status: u16,
    /// Why.
    pub message: String,
}

impl Refused {
    pub(super) fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AddBody {
    project: String,
    text: String,
    #[serde(default)]
    notes: Vec<String>,
    section: Option<String>,
    kind: Option<String>,
    model: Option<String>,
    review: Option<u8>,
    close: Option<String>,
    merge: Option<String>,
    migration: Option<bool>,
    scene: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadAllBody {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GroomBody {
    project: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnalyzeBody {
    ids: Vec<i64>,
    note: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelBody {
    ids: Vec<i64>,
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReanalyzeBody {
    note: Option<String>,
    #[serde(default)]
    answers: Vec<AnswerBody>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerBody {
    n: u32,
    answer: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyBody {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StartDepsBody {
    #[serde(default)]
    ids: Option<Vec<i64>>,
}

#[derive(Debug, Default)]
enum Patch<T> {
    #[default]
    Keep,
    Clear,
    Set(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Option::<T>::deserialize(deserializer)?.map_or(Self::Clear, Self::Set))
    }
}

impl<T> Patch<T> {
    #[expect(
        clippy::option_option,
        reason = "BacklogEdit's own shape: absent stays, `Some(None)` clears"
    )]
    fn into_edit<U>(self, set: impl FnOnce(T) -> U) -> Option<Option<U>> {
        match self {
            Self::Keep => None,
            Self::Clear => Some(None),
            Self::Set(value) => Some(Some(set(value))),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditBody {
    text: Option<String>,
    title: Option<String>,
    project: Option<String>,
    #[serde(default)]
    section: Patch<String>,
    owner: Option<BacklogOwner>,
    #[serde(default)]
    not_before: Patch<BacklogDate>,
    #[serde(default)]
    due: Patch<BacklogDate>,
    append: Option<String>,
    #[serde(default)]
    parent: Patch<i64>,
    go: Option<bool>,
    brief: Option<String>,
    task_kind: Option<String>,
    model: Option<Model>,
    review: Option<u8>,
    merge: Option<MergeMode>,
    close: Option<CloseMode>,
    effort: Option<Effort>,
    migration: Option<bool>,
    scene: Option<String>,
    allow_ask: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DependBody {
    on: Vec<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UndependBody {
    on: i64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockBody {
    reason: BlockReason,
    note: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GoBody {
    ids: Vec<i64>,
    on: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderBody {
    id: i64,
    before: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReopenBody {
    #[serde(default)]
    note: Option<String>,
}

impl WriteAction {
    /// The write `path` asks for with `body` (JSON; empty for a body-less verb). Pure.
    ///
    /// # Errors
    ///
    /// A [`Refused`] with 400 for a body that does not parse, has unknown fields, or passes a limit.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per route, each a parse and its limits"
    )]
    pub fn parse(path: WritePath, body: &[u8]) -> Result<Self, Refused> {
        let body = if body.iter().all(u8::is_ascii_whitespace) {
            b"{}".as_slice()
        } else {
            body
        };
        if body.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
            return Err(Refused::new(400, "the body is a JSON object"));
        }
        let bad = |error: serde_json::Error| Refused::new(400, format!("the body: {error}"));
        match path {
            WritePath::Add => {
                let add: AddBody = serde_json::from_slice(body).map_err(bad)?;
                if add.notes.len() > NOTES_MAX {
                    return Err(Refused::new(400, format!("at most {NOTES_MAX} note lines")));
                }
                for line in add.notes.iter().chain(std::iter::once(&add.text)) {
                    limit(line)?;
                }
                let plan = plan_of(&add)?;
                Ok(Self::Add {
                    project: add.project,
                    text: add.text,
                    notes: add.notes,
                    section: add.section,
                    plan,
                })
            }
            WritePath::Analyze => {
                let analyze: AnalyzeBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Analyze {
                    ids: ids(analyze.ids)?,
                    note: words(analyze.note)?,
                })
            }
            WritePath::Cancel => {
                let cancel: CancelBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Cancel {
                    ids: ids(cancel.ids)?,
                    reason: words(cancel.reason)?,
                })
            }
            WritePath::Groom => {
                let groom: GroomBody = serde_json::from_slice(body).map_err(bad)?;
                limit(&groom.project)?;
                Ok(Self::Groom {
                    project: groom.project,
                })
            }
            WritePath::Go => {
                let go: GoBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Go {
                    ids: ids(go.ids)?,
                    on: go.on,
                })
            }
            WritePath::ReadAll => {
                let _: ReadAllBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::ReadAll)
            }
            WritePath::Order => {
                let order: OrderBody = serde_json::from_slice(body).map_err(bad)?;
                if order.id <= 0 || order.before.is_some_and(|before| before <= 0) {
                    return Err(Refused::new(400, "item ids are positive"));
                }
                Ok(Self::Order {
                    id: order.id,
                    before: order.before,
                })
            }
            WritePath::Edit { id } => {
                let edit: EditBody = serde_json::from_slice(body).map_err(bad)?;
                let allow_ask = edit.allow_ask.clone();
                for command in allow_ask.iter().flatten() {
                    limit(command)?;
                }
                Ok(Self::Edit {
                    id,
                    edit: Box::new(edit.into_edit()?),
                    allow_ask,
                })
            }
            WritePath::Depend { id } => {
                let depend: DependBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Depend {
                    id,
                    on: ids(depend.on)?,
                })
            }
            WritePath::Undepend { id } => {
                let undepend: UndependBody = serde_json::from_slice(body).map_err(bad)?;
                if undepend.on <= 0 {
                    return Err(Refused::new(400, "item ids are positive"));
                }
                Ok(Self::Undepend {
                    id,
                    on: undepend.on,
                })
            }
            WritePath::Block { id } => {
                let block: BlockBody = serde_json::from_slice(body).map_err(bad)?;
                if !matches!(block.reason, BlockReason::Decision | BlockReason::Event) {
                    return Err(Refused::new(400, "a block is for a decision or an event"));
                }
                let note = words(Some(block.note))?
                    .ok_or_else(|| Refused::new(400, "a block needs a note"))?;
                Ok(Self::Block {
                    id,
                    reason: block.reason,
                    note,
                })
            }
            WritePath::Reanalyze { id } => {
                let again: ReanalyzeBody = serde_json::from_slice(body).map_err(bad)?;
                if again.answers.len() > ANSWERS_MAX {
                    return Err(Refused::new(400, format!("at most {ANSWERS_MAX} answers")));
                }
                let mut parts: Vec<String> = words(again.note)?.into_iter().collect();
                for answer in again.answers {
                    limit(&answer.answer)?;
                    let text = one_line(&answer.answer);
                    if !text.is_empty() {
                        parts.push(format!("Answer {}: {text}", answer.n));
                    }
                }
                Ok(Self::Reanalyze {
                    id,
                    note: (!parts.is_empty()).then(|| parts.join("; ")),
                })
            }
            WritePath::ReopenFinding { id } => {
                let reopen: ReopenBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::ReopenFinding {
                    id,
                    note: words(reopen.note)?,
                })
            }
            WritePath::CancelTask { id } => {
                let _empty: EmptyBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::CancelTask { id })
            }
            WritePath::RereadOutput { item, output } => {
                let _empty: EmptyBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::RereadOutput { item, output })
            }
            WritePath::Item {
                id,
                verb: ItemVerb::StartDeps,
            } => {
                let chosen: StartDepsBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::StartDeps {
                    id,
                    ids: chosen.ids.map(ids).transpose()?,
                })
            }
            WritePath::Item { id, verb } => {
                let _empty: EmptyBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Item { id, verb })
            }
            WritePath::Action(path) => {
                let words = |text| words(text).map_err(|refused| BadBody(refused.message));
                Action::parse(path, body, words)
                    .map(Self::Action)
                    .map_err(|bad| Refused::new(400, bad.0))
            }
        }
    }
}

impl EditBody {
    fn into_edit(self) -> Result<BacklogEdit, Refused> {
        for text in [
            &self.text,
            &self.title,
            &self.project,
            &self.append,
            &self.brief,
            &self.task_kind,
        ]
        .into_iter()
        .flatten()
        {
            limit(text)?;
        }
        if let Patch::Set(section) = &self.section {
            limit(section)?;
        }
        if self.review.is_some_and(|review| review > 3) {
            return Err(Refused::new(400, "the review level is 0 to 3"));
        }
        if matches!(self.parent, Patch::Set(parent) if parent <= 0) {
            return Err(Refused::new(400, "item ids are positive"));
        }
        let scene = self
            .scene
            .as_deref()
            .map(|scene| check_scene(scene).map(str::to_owned))
            .transpose()
            .map_err(|error| Refused::new(400, error.to_string()))?;
        Ok(BacklogEdit {
            text: self.text,
            title: self.title,
            project: self.project,
            section: self
                .section
                .into_edit(|section| section.trim().to_owned())
                .map(|section| section.filter(|section| !section.is_empty())),
            owner: self.owner,
            not_before: self.not_before.into_edit(|date| date),
            due: self.due.into_edit(|date| date),
            append: self.append,
            added: None,
            plan: ItemPlan {
                brief: self.brief,
                task_kind: self.task_kind,
                model: self.model.map(|model| model.as_str().to_owned()),
                review: self.review,
                merge: self.merge,
                close: self.close,
                effort: self.effort,
                migration: self.migration,
                scene,
            },
            go: self.go,
            parent: self.parent.into_edit(|parent| parent),
        })
    }
}

/// A flag field's word, trimmed; none when it is absent or blank.
fn word(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str)
        .map(str::trim)
        .filter(|word| !word.is_empty())
}

/// The plan a new ticket's flag fields name: each field checked against its vocabulary, a field left out unset.
fn plan_of(add: &AddBody) -> Result<ItemPlan, Refused> {
    let bad =
        |what: &str, error: &dyn std::fmt::Display| Refused::new(400, format!("{what}: {error}"));
    let kind = add
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|kind| !kind.is_empty());
    if let Some(kind) = kind
        && (kind.len() > 32
            || !kind.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
            }))
    {
        return Err(Refused::new(400, "kind is a lowercase word"));
    }
    let model = word(add.model.as_ref())
        .map(|text| text.parse::<Model>().map_err(|error| bad("model", &error)))
        .transpose()?;
    if add.review.is_some_and(|level| level > 3) {
        return Err(Refused::new(400, "review is a level from 0 to 3"));
    }
    let close = word(add.close.as_ref())
        .map(|text| {
            text.parse::<CloseMode>()
                .map_err(|error| bad("close", &error))
        })
        .transpose()?;
    let merge = word(add.merge.as_ref())
        .map(|text| {
            text.parse::<MergeMode>()
                .map_err(|error| bad("merge", &error))
        })
        .transpose()?;
    let scene = add
        .scene
        .as_deref()
        .map(parse_scene)
        .transpose()
        .map_err(|error| Refused::new(400, error.to_string()))?
        .flatten();
    Ok(ItemPlan {
        brief: None,
        task_kind: kind.map(str::to_owned),
        model: model.map(|model| model.to_string()),
        review: add.review,
        merge,
        close,
        effort: None,
        migration: add.migration,
        scene,
    })
}

fn limit(text: &str) -> Result<(), Refused> {
    if text.chars().count() > NOTE_MAX {
        return Err(Refused::new(
            400,
            format!("a text is at most {NOTE_MAX} characters"),
        ));
    }
    Ok(())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn words(text: Option<String>) -> Result<Option<String>, Refused> {
    let Some(text) = text else {
        return Ok(None);
    };
    limit(&text)?;
    let line = one_line(&text);
    Ok((!line.is_empty()).then_some(line))
}

fn ids(ids: Vec<i64>) -> Result<Vec<i64>, Refused> {
    if ids.is_empty() || ids.len() > IDS_MAX {
        return Err(Refused::new(
            400,
            format!("between 1 and {IDS_MAX} item ids"),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for id in &ids {
        if *id <= 0 || !seen.insert(*id) {
            return Err(Refused::new(
                400,
                format!("item id {id} is not a positive id given once"),
            ));
        }
    }
    Ok(ids)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AskAnswerBody {
    choice: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseBody {
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DropBody {
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CleanBody {
    dry_run: bool,
    #[serde(default)]
    gc: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReapBody {
    dry_run: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ParkBody {
    #[serde(default)]
    deadline_s: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PauseBody {
    #[serde(default)]
    note: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionEmptyBody {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConsoleBody {
    #[serde(default)]
    new: bool,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    session: Option<String>,
}

/// Why a body was refused: a message for a 400.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadBody(pub String);

impl Action {
    /// The action `path` asks for with `body`, a JSON object already checked to start with `{`. `words` checks and
    /// folds a free text the way the backlog writes do. Pure.
    ///
    /// # Errors
    ///
    /// A [`BadBody`] for a body that does not parse, has unknown fields or passes a limit: `clean` and `reap` need
    /// `dry_run` named, so a bare `{}` never applies them.
    pub fn parse(
        path: ActionPath,
        body: &[u8],
        words: impl Fn(Option<String>) -> Result<Option<String>, BadBody>,
    ) -> Result<Self, BadBody> {
        let bad = |error: serde_json::Error| BadBody(format!("the body: {error}"));
        match path {
            ActionPath::Answer { ask } => {
                let answer: AskAnswerBody = serde_json::from_slice(body).map_err(bad)?;
                let choice = words(Some(answer.choice))?
                    .ok_or_else(|| BadBody("`choice` names one of the ask's options".to_owned()))?;
                Ok(Self::Answer { ask, choice })
            }
            ActionPath::Close { task } => {
                let close: CloseBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Close {
                    task,
                    force: close.force,
                })
            }
            ActionPath::Drop { task } => {
                let drop_body: DropBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Drop {
                    task,
                    reason: words(drop_body.reason)?,
                })
            }
            ActionPath::Clean => {
                let clean: CleanBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Clean {
                    dry_run: clean.dry_run,
                    gc: clean.gc,
                })
            }
            ActionPath::Reap => {
                let reap: ReapBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Reap {
                    dry_run: reap.dry_run,
                })
            }
            ActionPath::Park => {
                let park: ParkBody = serde_json::from_slice(body).map_err(bad)?;
                if let Some(seconds) = park.deadline_s
                    && !(PARK_DEADLINE_MIN..=PARK_DEADLINE_MAX).contains(&seconds)
                {
                    return Err(BadBody(format!(
                        "`deadline_s` is between {PARK_DEADLINE_MIN} and {PARK_DEADLINE_MAX} seconds"
                    )));
                }
                Ok(Self::Park {
                    deadline_s: park.deadline_s,
                })
            }
            ActionPath::Resume => {
                let _empty: ActionEmptyBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Resume)
            }
            ActionPath::Console => {
                let console: ConsoleBody = serde_json::from_slice(body).map_err(bad)?;
                let project = words(console.project)?;
                let session = words(console.session)?;
                if session.is_some() && (console.new || project.is_some()) {
                    return Err(BadBody(
                        "`session` focuses a live console and excludes `new` and `project`"
                            .to_owned(),
                    ));
                }
                Ok(Self::Console {
                    new: console.new,
                    project,
                    session,
                })
            }
            ActionPath::Desk => {
                let desk: ConsoleBody = serde_json::from_slice(body).map_err(bad)?;
                let project = words(desk.project)?;
                let session = words(desk.session)?;
                if session.is_some() && (desk.new || project.is_some()) {
                    return Err(BadBody(
                        "`session` focuses a live desk and excludes `new` and `project`".to_owned(),
                    ));
                }
                Ok(Self::Desk {
                    new: desk.new,
                    project,
                    session,
                })
            }
            ActionPath::DispatchPause => {
                let pause: PauseBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::DispatchPause {
                    note: words(pause.note)?,
                })
            }
            ActionPath::DispatchResume => {
                let _empty: ActionEmptyBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::DispatchResume)
            }
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::*;

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the parser takes a fallible check, as the server's is"
    )]
    fn words(text: Option<String>) -> Result<Option<String>, BadBody> {
        Ok(text
            .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|text| !text.is_empty()))
    }

    #[test]
    fn a_finding_reopen_takes_an_optional_note_and_nothing_else() {
        let path = WritePath::ReopenFinding { id: 4 };
        assert_eq!(
            WriteAction::parse(path, b""),
            Ok(WriteAction::ReopenFinding { id: 4, note: None }),
            "no body"
        );
        assert_eq!(
            WriteAction::parse(path, br#"{"note":"  not\n so  "}"#),
            Ok(WriteAction::ReopenFinding {
                id: 4,
                note: Some("not so".to_owned())
            }),
            "a note is one line"
        );
        for bad in [
            br#"{"force":true}"#.as_slice(),
            br#"{"note":1}"#,
            b"[1]",
            b"note",
        ] {
            let refused = WriteAction::parse(path, bad).unwrap_err();
            assert_eq!(refused.status, 400, "{bad:?}");
        }
        let long = format!(r#"{{"note":"{}"}}"#, "x".repeat(NOTE_MAX + 1));
        assert_eq!(
            WriteAction::parse(path, long.as_bytes())
                .unwrap_err()
                .status,
            400,
            "a long note"
        );
        assert_eq!(
            WriteAction::ReopenFinding { id: 4, note: None }.name(),
            "reopen-finding"
        );
    }

    #[test]
    fn an_add_carries_the_flags_the_user_chose_as_a_checked_plan() {
        let flagged = WriteAction::parse(
            WritePath::Add,
            br#"{"project":"demo","text":"An idea","kind":"explore","model":"sonnet","review":2,"close":"silent","merge":"ask"}"#,
        )
        .unwrap();
        assert_eq!(
            flagged,
            WriteAction::Add {
                project: "demo".to_owned(),
                text: "An idea".to_owned(),
                notes: Vec::new(),
                section: None,
                plan: ItemPlan {
                    brief: None,
                    task_kind: Some("explore".to_owned()),
                    model: Some("sonnet".to_owned()),
                    review: Some(2),
                    merge: Some(MergeMode::Ask),
                    close: Some(CloseMode::Silent),
                    effort: None,
                    migration: None,
                    scene: None,
                },
            }
        );
        for body in [
            br#"{"project":"demo","text":"x","model":"gpt"}"#.as_slice(),
            br#"{"project":"demo","text":"x","review":4}"#,
            br#"{"project":"demo","text":"x","close":"never"}"#,
            br#"{"project":"demo","text":"x","merge":"maybe"}"#,
            br#"{"project":"demo","text":"x","kind":"Code Now"}"#,
        ] {
            let refused = WriteAction::parse(WritePath::Add, body).unwrap_err();
            assert_eq!(refused.status, 400, "{}", String::from_utf8_lossy(body));
        }
        assert_eq!(
            WritePath::of("/api/items/7/start-now"),
            Some(WritePath::Item {
                id: 7,
                verb: ItemVerb::StartNow
            })
        );
        assert!(
            WriteAction::Item {
                id: 7,
                verb: ItemVerb::StartNow
            }
            .spawns()
        );
    }

    #[test]
    fn bodies_parse_strictly_with_their_limits() {
        let add = WriteAction::parse(
            WritePath::Add,
            br#"{"project":"demo","text":"An idea","notes":["why"]}"#,
        )
        .unwrap();
        assert_eq!(
            add,
            WriteAction::Add {
                project: "demo".to_owned(),
                text: "An idea".to_owned(),
                notes: vec!["why".to_owned()],
                section: None,
                plan: ItemPlan::default(),
            },
            "add"
        );
        let analyze = WriteAction::parse(
            WritePath::Analyze,
            br#"{"ids":[3,4],"note":"  look\n at it "}"#,
        )
        .unwrap();
        assert_eq!(
            analyze,
            WriteAction::Analyze {
                ids: vec![3, 4],
                note: Some("look at it".to_owned()),
            },
            "analyze"
        );
        let again = WritePath::Reanalyze { id: 5 };
        assert_eq!(
            WriteAction::parse(
                again,
                br#"{"note":"smaller","answers":[{"n":1,"answer":"headwork"},{"n":2,"answer":"  "}]}"#
            )
            .unwrap(),
            WriteAction::Reanalyze {
                id: 5,
                note: Some("smaller; Answer 1: headwork".to_owned()),
            },
            "reanalyze"
        );
        let start = WritePath::Item {
            id: 5,
            verb: ItemVerb::Start,
        };
        for empty in [&b""[..], b"{}", b" \n"] {
            assert_eq!(
                WriteAction::parse(start, empty).unwrap(),
                WriteAction::Item {
                    id: 5,
                    verb: ItemVerb::Start
                },
                "{empty:?}"
            );
        }
        let long = format!(r#"{{"ids":[1],"note":"{}"}}"#, "x".repeat(NOTE_MAX + 1));
        let many: Vec<i64> = (1..=i64::try_from(IDS_MAX).unwrap() + 1).collect();
        let many = serde_json::json!({ "ids": many }).to_string();
        let refusals: [(WritePath, &[u8]); 11] = [
            (WritePath::Add, br#"{"project":"demo"}"#),
            (
                WritePath::Add,
                br#"{"project":"demo","text":"x","owner":"user"}"#,
            ),
            (WritePath::Add, b"project=demo&text=x"),
            (WritePath::Analyze, br#"{"ids":[]}"#),
            (WritePath::Analyze, br#"{"ids":[1,1]}"#),
            (WritePath::Analyze, br#"{"ids":[0]}"#),
            (WritePath::Analyze, long.as_bytes()),
            (WritePath::Cancel, many.as_bytes()),
            (WritePath::Cancel, br#"{"ids":[1],"force":true}"#),
            (start, br#"{"x":1}"#),
            (start, b"[]"),
        ];
        for (path, body) in refusals {
            assert_eq!(
                WriteAction::parse(path, body).map_err(|refused| refused.status),
                Err(400),
                "{path:?} {}",
                String::from_utf8_lossy(body)
            );
        }
    }

    fn console(body: &str) -> Result<Action, BadBody> {
        Action::parse(ActionPath::Console, body.as_bytes(), words)
    }

    #[test]
    fn the_console_body_carries_new_project_and_session() {
        assert_eq!(
            console("{}").unwrap(),
            Action::Console {
                new: false,
                project: None,
                session: None
            }
        );
        assert_eq!(
            console(r#"{"new":true,"project":"  demo  "}"#).unwrap(),
            Action::Console {
                new: true,
                project: Some("demo".to_owned()),
                session: None
            }
        );
        assert_eq!(
            console(r#"{"session":"s-1","project":""}"#).unwrap(),
            Action::Console {
                new: false,
                project: None,
                session: Some("s-1".to_owned())
            }
        );
    }

    #[test]
    fn the_console_body_refuses_a_session_with_new_or_a_project_and_unknown_fields() {
        for body in [
            r#"{"new":true,"session":"s-1"}"#,
            r#"{"project":"demo","session":"s-1"}"#,
            r#"{"x":1}"#,
        ] {
            assert!(console(body).is_err(), "{body}");
        }
    }

    #[test]
    fn bodies_parse_strictly() {
        let parse = |path, body: &str| Action::parse(path, body.as_bytes(), words);
        assert!(
            parse(ActionPath::Clean, "{}")
                .unwrap_err()
                .0
                .contains("dry_run"),
            "clean needs dry_run named"
        );
        assert!(parse(ActionPath::Reap, "{}").is_err(), "reap needs dry_run");
        assert_eq!(
            parse(ActionPath::Clean, r#"{"dry_run":false,"gc":true}"#).unwrap(),
            Action::Clean {
                dry_run: false,
                gc: true
            },
            "clean applies"
        );
        assert_eq!(
            parse(ActionPath::Close { task: 4 }, "{}").unwrap(),
            Action::Close {
                task: 4,
                force: false
            },
            "close defaults to no force"
        );
        assert!(
            parse(ActionPath::Close { task: 4 }, r#"{"force":true,"x":1}"#).is_err(),
            "unknown fields are refused"
        );
        assert!(
            parse(ActionPath::Answer { ask: 2 }, r#"{"choice":"  "}"#).is_err(),
            "a blank choice is refused"
        );
        assert_eq!(
            parse(ActionPath::Answer { ask: 2 }, r#"{"choice":" Keep  it "}"#).unwrap(),
            Action::Answer {
                ask: 2,
                choice: "Keep it".to_owned()
            },
            "a choice is folded to one line"
        );
        assert!(
            parse(ActionPath::Park, r#"{"deadline_s":5}"#).is_err(),
            "a park deadline below the floor is refused"
        );
        assert_eq!(
            parse(ActionPath::Park, r#"{"deadline_s":120}"#).unwrap(),
            Action::Park {
                deadline_s: Some(120)
            },
            "a park deadline in range is kept"
        );
        assert!(
            parse(ActionPath::Resume, r#"{"x":1}"#).is_err(),
            "resume takes no fields"
        );
    }
}
