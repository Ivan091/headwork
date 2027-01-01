//! Reads a request into a [`WriteAction`] or an [`Action`]: the JSON body of each write, its limits and its refusals.
//!
//! The console's tools parse the body they build for a write, so it passes the checks of every caller. Pure: nothing
//! here reads a store, a file or a socket.

use headwork_core::backlog::{
    BacklogDate, BacklogOwner, BlockReason, DepNeeds, ItemKind, LimitedField, LoopChange,
    check_length, check_scene, parse_scene,
};
use headwork_core::{CloseMode, Effort, MergeMode, Model};
use headwork_store::{BacklogEdit, ItemPlan, ItemShape};
use serde::Deserialize;

use super::actions::{Action, ActionPath, WriteAction, WritePath};
use super::backlog::AddRequest;

/// The most ids one analyze or cancel takes.
pub const IDS_MAX: usize = 100;

/// The most answers one re-analysis takes.
pub const ANSWERS_MAX: usize = 20;

/// The most note lines one added item takes.
pub const NOTES_MAX: usize = 20;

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
    title: Option<String>,
    brief: Option<String>,
    #[serde(default)]
    notes: Vec<String>,
    section: Option<String>,
    owner: Option<String>,
    not_before: Option<String>,
    due: Option<String>,
    #[serde(default)]
    after: Vec<i64>,
    #[serde(default)]
    installed: Vec<i64>,
    epic: Option<bool>,
    parent: Option<i64>,
    kind: Option<String>,
    model: Option<String>,
    review: Option<u8>,
    close: Option<String>,
    merge: Option<String>,
    migration: Option<bool>,
    scene: Option<String>,
    keep: Option<bool>,
    #[serde(rename = "loop")]
    loop_goal: Option<String>,
    loop_max_cycles: Option<u32>,
    loop_metric: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadAllBody {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnalyzeBody {
    ids: Vec<i64>,
    note: Option<String>,
    #[serde(default)]
    park: bool,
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
    keep: Option<bool>,
    #[serde(rename = "loop")]
    loop_goal: Option<String>,
    loop_max_cycles: Option<u32>,
    loop_metric: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DependBody {
    on: Vec<i64>,
    #[serde(default)]
    installed: bool,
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
struct OrderBody {
    id: i64,
    before: Option<i64>,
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
                for line in &add.notes {
                    limit(LimitedField::Note, line)?;
                }
                limit(LimitedField::Text, &add.text)?;
                for (field, text) in [
                    (LimitedField::Title, &add.title),
                    (LimitedField::Brief, &add.brief),
                    (LimitedField::Section, &add.section),
                ] {
                    if let Some(text) = text {
                        limit(field, text)?;
                    }
                }
                Ok(Self::Add(Box::new(add_request(add)?)))
            }
            WritePath::Analyze => {
                let analyze: AnalyzeBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Analyze {
                    ids: ids(analyze.ids)?,
                    note: words(analyze.note, LimitedField::Note)?,
                    park: analyze.park,
                })
            }
            WritePath::Cancel => {
                let cancel: CancelBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Cancel {
                    ids: ids(cancel.ids)?,
                    reason: words(cancel.reason, LimitedField::Reason)?,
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
                Ok(Self::Edit {
                    id,
                    edit: Box::new(edit.into_edit()?),
                })
            }
            WritePath::Depend { id } => {
                let depend: DependBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Depend {
                    id,
                    on: ids(depend.on)?,
                    needs: if depend.installed {
                        DepNeeds::Installed
                    } else {
                        DepNeeds::Merged
                    },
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
                if !matches!(
                    block.reason,
                    BlockReason::Decision | BlockReason::Event | BlockReason::Paused
                ) {
                    return Err(Refused::new(
                        400,
                        "a block is `decision`, `event` or `paused`",
                    ));
                }
                let note = words(Some(block.note), LimitedField::Note)?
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
                let mut parts: Vec<String> =
                    words(again.note, LimitedField::Note)?.into_iter().collect();
                for answer in again.answers {
                    limit(LimitedField::Answer, &answer.answer)?;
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
            WritePath::CancelTask { id } => {
                let _empty: EmptyBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::CancelTask { id })
            }
            WritePath::Item { id, verb } => {
                let _empty: EmptyBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Item { id, verb })
            }
            WritePath::Action(path) => {
                let words = |text| {
                    words(text, LimitedField::Reason).map_err(|refused| BadBody(refused.message))
                };
                Action::parse(path, body, words)
                    .map(Self::Action)
                    .map_err(|bad| Refused::new(400, bad.0))
            }
        }
    }
}

impl EditBody {
    fn into_edit(self) -> Result<BacklogEdit, Refused> {
        for (field, text) in [
            (LimitedField::Text, &self.text),
            (LimitedField::Title, &self.title),
            (LimitedField::Other("project"), &self.project),
            (LimitedField::Note, &self.append),
            (LimitedField::Brief, &self.brief),
            (LimitedField::Other("task_kind"), &self.task_kind),
        ] {
            if let Some(text) = text {
                limit(field, text)?;
            }
        }
        if let Patch::Set(section) = &self.section {
            limit(LimitedField::Section, section)?;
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
        let loop_change = loop_change(
            self.loop_goal.as_deref(),
            self.loop_max_cycles,
            self.loop_metric.as_deref(),
        )?;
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
                loop_spec: None,
                brief: self.brief,
                task_kind: self.task_kind,
                model: self.model.map(|model| model.as_str().to_owned()),
                review: self.review,
                merge: self.merge,
                close: self.close,
                effort: self.effort,
                migration: self.migration,
                scene,
                keep: self.keep,
            },
            loop_change,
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
fn add_request(add: AddBody) -> Result<AddRequest, Refused> {
    let plan = plan_of(&add)?;
    let bad =
        |what: &str, error: &dyn std::fmt::Display| Refused::new(400, format!("{what}: {error}"));
    let owner = word(add.owner.as_ref())
        .map(|text| {
            text.parse::<BacklogOwner>()
                .map_err(|error| bad("owner", &error))
        })
        .transpose()?;
    let date = |what: &str, text: Option<&String>| {
        word(text)
            .map(|text| {
                text.parse::<BacklogDate>()
                    .map_err(|error| bad(what, &error))
            })
            .transpose()
    };
    let not_before = date("not_before", add.not_before.as_ref())?;
    let due = date("due", add.due.as_ref())?;
    Ok(AddRequest {
        project: add.project,
        text: add.text,
        title: add.title,
        section: add.section,
        owner,
        not_before,
        due,
        notes: add.notes,
        shape: ItemShape {
            kind: add.epic.unwrap_or(false).then_some(ItemKind::Epic),
            parent: add.parent,
            after: add.after,
            installed: add.installed,
            plan,
        },
    })
}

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
    let loop_spec = loop_change(
        add.loop_goal.as_deref(),
        add.loop_max_cycles,
        add.loop_metric.as_deref(),
    )?
    .for_new_item()
    .map_err(|error| Refused::new(400, error.to_string()))?;
    Ok(ItemPlan {
        loop_spec: loop_spec.map(Box::new),
        brief: add.brief.clone(),
        task_kind: kind.map(str::to_owned),
        model: model.map(|model| model.to_string()),
        review: add.review,
        merge,
        close,
        effort: None,
        migration: add.migration,
        scene,
        keep: add.keep,
    })
}

fn loop_change(
    goal: Option<&str>,
    max_cycles: Option<u32>,
    metric: Option<&str>,
) -> Result<LoopChange, Refused> {
    LoopChange::from_fields(goal, max_cycles, metric)
        .map_err(|error| Refused::new(400, error.to_string()))
}

fn limit(field: LimitedField, text: &str) -> Result<(), Refused> {
    check_length(field, text).map_err(|error| Refused::new(400, error.to_string()))
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn words(text: Option<String>, field: LimitedField) -> Result<Option<String>, Refused> {
    let Some(text) = text else {
        return Ok(None);
    };
    limit(field, &text)?;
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
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::super::actions::ItemVerb;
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

    fn an_add(notes: Vec<String>, plan: ItemPlan) -> WriteAction {
        WriteAction::Add(Box::new(AddRequest {
            project: "demo".to_owned(),
            text: "An idea".to_owned(),
            title: None,
            section: None,
            owner: None,
            not_before: None,
            due: None,
            notes,
            shape: ItemShape {
                plan,
                ..ItemShape::default()
            },
        }))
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
            an_add(
                Vec::new(),
                ItemPlan {
                    loop_spec: None,
                    brief: None,
                    task_kind: Some("explore".to_owned()),
                    model: Some("sonnet".to_owned()),
                    review: Some(2),
                    merge: Some(MergeMode::Ask),
                    close: Some(CloseMode::Silent),
                    effort: None,
                    migration: None,
                    scene: None,
                    keep: None,
                }
            )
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
            an_add(vec!["why".to_owned()], ItemPlan::default()),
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
                park: false,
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
        let long = format!(
            r#"{{"ids":[1],"note":"{}"}}"#,
            "x".repeat(LimitedField::Note.cap() + 1)
        );
        let many: Vec<i64> = (1..=i64::try_from(IDS_MAX).unwrap() + 1).collect();
        let many = serde_json::json!({ "ids": many }).to_string();
        let refusals: [(WritePath, &[u8]); 11] = [
            (WritePath::Add, br#"{"project":"demo"}"#),
            (
                WritePath::Add,
                br#"{"project":"demo","text":"x","go":true}"#,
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
    }
}
