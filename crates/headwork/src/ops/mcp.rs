//! The MCP server (design section 3.3): JSON-RPC over stdio, newline-delimited, offering the orchestrator's or a worker's tools
//! by the identity the store records for the session the launcher named.
//!
//! The role is read once and checked again on every call. It comes from the store's row of the session that
//! `HEADWORK_SESSION` names, never from `HEADWORK_ROLE` ([`Identity::resolve`]), so `HEADWORK_ROLE=orchestrator headwork mcp`
//! in a worker's shell still gets the worker's tools. A session without an identity is unmanaged: it sees no tools and
//! every call is refused. A worker's tools also need the session row of a task.

use std::io::{BufRead, Write};

use anyhow::{Context, Result, anyhow, bail};
use headwork_adapters::git::GitHost;
use headwork_core::backlog::{BacklogOwner, TaskHolds};
use headwork_core::backlog::{ItemStatus, OutputKind, Target, TaskOutcome};
use headwork_core::config::ParkPolicy;
use headwork_core::gate::GateClass;
use headwork_core::lifecycle::Trigger;
use headwork_core::{
    CloseMode, Effort, MachineMode, MergeMode, Model, PermissionMode, ProjectName, RecapKind, Role,
    Slug, TaskRequest, TaskShape, TaskState, Words, user_go,
};
use headwork_store::{Board, NewPr, NewRecap, Store, StoreError, Task, TaskId};
use serde_json::{Value, json};

use super::close::{
    OwnExit, begin_own_close, close, close_dropped_part, close_forced, end_closing,
};
use super::identity::Identity;
use super::jobs::{self, Registration};
use super::review_loop;
use super::rules;
use super::spawn::{SpawnRequest, pump, spawn_shaped};
use super::{Env, close::reap};

/// The protocol revision offered when the client names none.
pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// The statuses a `report` may carry.
pub const STATUSES: [&str; 4] = ["progress", "review", "blocked", "done"];

struct ToolDef {
    name: &'static str,
    description: &'static str,
    roles: &'static [Role],
    schema: fn() -> Value,
}

const BOTH: &[Role] = &[Role::Orchestrator, Role::Worker];
const ORCHESTRATOR: &[Role] = &[Role::Orchestrator];
const WORKER: &[Role] = &[Role::Worker];

/// The worker tools only a lead's session sees and may call.
const LEAD_TOOLS: &[&str] = &["part_spawn", "part_drop"];

/// The worker tools of a task under review, which a lead's and a part's session see and may call; a reviewer part
/// does not, since nothing reviews a review.
const REVIEWED_TOOLS: &[&str] = &["review_start", "review_resolve"];

/// The `merge` parameter of `spawn` and `part_spawn`.
const SPAWN_MERGE_HELP: &str = concat!(
    "ask: user merges; auto: worker merges when clean (needs a review, no allow_ask; at level 3 also ",
    "merge-auto-deletes enforced and deliver = pr); else ask"
);

const TITLE_HELP: &str = concat!(
    "A short title, at most 70 characters, for a card and a list; `text` stays the description. ",
    "Set it: absent, it is cut from the first clause of the text.",
);

/// The tools that write an item's fields: none takes `allow_ask`, which only the user sets.
const ITEM_FIELD_TOOLS: &[&str] = &[
    "backlog_add",
    "backlog_edit",
    "plan_add",
    "plan_edit",
    "analysis_brief",
    "analysis_split",
    "analysis_finish",
];

/// The orchestrator tools an explorer (a task of kind `explore`, not a part) and a lead also see and may call.
const EXPLORER_TOOLS: &[&str] = &["backlog_list", "backlog_add"];

/// The worker tools only an epic explorer (an explorer linked to an epic, `docs/backlog.md`, section 12) sees and may call.
const EPIC_TOOLS: &[&str] = &[
    "plan_list",
    "plan_add",
    "plan_edit",
    "plan_depend",
    "plan_undepend",
    "plan_cancel",
    "plan_finish",
];

const PLAN_MODEL_HELP: &str = concat!(
    "The model; name it only when it differs from the flag table's (the kind's configured model, Opus for explore ",
    "and review 3, else the default)."
);

/// The help text of a plan's `migration` field.
const MIGRATION_HELP: &str =
    "Whether the task adds a numbered store migration; a second such task of the project waits.";
/// The help text of a plan's or part's `scene` field.
const SCENE_HELP: &str = concat!(
    "The me-sim scene id the task works on (at most 100 characters, no control characters); ",
    "a second task on the same scene waits. A blank value is none on a new task and clears the scene on `plan_edit`."
);

/// The worker tools only an item's analyzer (`docs/backlog.md`, section 15) sees and may call; each call checks that its item is
/// still under analysis.
const ANALYSIS_TOOLS: &[&str] = &["analysis_brief", "analysis_split", "analysis_finish"];

/// The worker tools only a reviewer lead (a part of kind `review`) sees and may call.
const REVIEWER_TOOLS: &[&str] = &[
    "review_next",
    "review_node_done",
    "review_deliver",
    "review_verdict",
    "review_finish",
];

/// The tools that act outside the store: they start or end a process, open a worktree, run git or write files elsewhere.
/// Over a sandbox home ([`Home::is_sandbox`]) each answers with a refusal before it runs, whatever the caller's role; the
/// other tools stay inside the store or, like [`SANDBOX_HOST_TOOLS`], reach the made-up terminal host only.
const SANDBOX_REFUSED_TOOLS: &[&str] = &[
    "spawn",
    "drop",
    "close",
    "answer",
    "queue",
    "clean",
    "reap",
    "update",
    "migrate_list",
    "migrate_mark",
    "park",
    "resume",
    "part_spawn",
    "part_drop",
    "job_register",
    "job_start",
    "job_stop",
    "job_forget",
    "worktree_add",
    "backlog_start",
    "backlog_analyze",
    "backlog_unblock",
    "backlog_retry",
    "backlog_integrate",
    "item_unblock",
    "review_start",
    "review_resolve",
    "review_next",
    "review_node_done",
    "review_deliver",
    "review_verdict",
    "review_finish",
];

/// The tools that open a pane through the terminal host, which over a sandbox home is a fake one that runs nothing.
#[cfg(test)]
const SANDBOX_HOST_TOOLS: &[&str] = &["helper_tab"];

const TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "board",
        description: "Tasks by state, queue order, pull requests, slots and machine mode.",
        roles: BOTH,
        schema: || {
            object(
                json!({ "all": { "type": "boolean", "description": "Include closed tasks." } }),
                &[],
            )
        },
    },
    ToolDef {
        name: "status",
        description: concat!(
            "One line per top-level task, rolled up from its parts: working, needs you, in review <PR URLs>, finished, ",
            "failed. What you tell the user unless asked for more.",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({ "all": { "type": "boolean", "description": "Include closed tasks." } }),
                &[],
            )
        },
    },
    ToolDef {
        name: "usage",
        description: concat!(
            "Tokens spent by every Claude session, by type (input, cache writes, cache reads, output), grouped by task, ",
            "project, kind, model, effort, role, agent, folder, day or session. Reads the transcripts changed since the ",
            "last read first.",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "by": {
                        "type": "string",
                        "enum": ["task", "project", "kind", "model", "effort", "role", "agent", "folder", "day", "session", "delegation"],
                        "description": "The grouping; task by default."
                    },
                    "since": { "type": "string", "description": "A span back from now (24h, 7d), a date or an RFC 3339 time." },
                    "task": { "type": "string", "description": "Only this task and its parts, as <project>-<slug>." },
                    "unmanaged": {
                        "type": "boolean",
                        "description": "Break sessions headwork did not start down instead of one unmanaged line."
                    }
                }),
                &[],
            )
        },
    },
    ToolDef {
        name: "inbox",
        description: "Everything waiting on the user, oldest first, each with the worker's name.",
        roles: BOTH,
        schema: || object(json!({}), &[]),
    },
    ToolDef {
        name: "item_show",
        description: concat!(
            "One backlog item with its fields, dependencies, children, tasks, pull requests, reviews, asks, recaps, reports ",
            "and outputs (facts, `body_chars`, a short `excerpt`; `item_output_show` reads one body). Read only."
        ),
        roles: BOTH,
        schema: || {
            object(
                json!({ "id": { "type": "integer", "description": "The backlog item's id." } }),
                &["id"],
            )
        },
    },
    ToolDef {
        name: "item_output_add",
        description: concat!(
            "Store an output on a backlog item. A worker's goes on its own task's item (no `id`); the orchestrator names `id`. ",
            "Give `body`, or `path` alone to store that file's text. A preview or render needs an existing `path`: it is ",
            "referenced, not copied. A body with a `path` under the writable notes folders is exported to that file. The same ",
            "kind and path (or title) replaces the older output, which stays in the history."
        ),
        roles: BOTH,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer", "description": "Orchestrator only." },
                    "kind": { "type": "string", "enum": ["report", "plan", "decision", "preview", "render", "note",
                        "pr_summary", "review_summary", "link"] },
                    "title": { "type": "string" },
                    "body": { "type": "string", "description": "Markdown." },
                    "path": { "type": "string" },
                    "url": { "type": "string" },
                    "meta": { "type": "object" }
                }),
                &["kind", "title"],
            )
        },
    },
    ToolDef {
        name: "item_output_show",
        description: "One output in full, by its id from `item_show`. Read only.",
        roles: BOTH,
        schema: || {
            object(
                json!({ "id": { "type": "integer", "description": "The output's id." } }),
                &["id"],
            )
        },
    },
    ToolDef {
        name: "item_output_list",
        description: "The outputs stored on a backlog item, current and replaced, newest first; an epic adds its children's. Read only.",
        roles: BOTH,
        schema: || {
            object(
                json!({ "id": { "type": "integer", "description": "Item id." } }),
                &["id"],
            )
        },
    },
    ToolDef {
        name: "spawn",
        description: "Create a task from a brief and start it in its own pane when a slot is free; otherwise it queues.",
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "project": { "type": "string" },
                    "slug": { "type": "string", "description": "kebab-case, unique among live tasks" },
                    "brief": { "type": "string", "description": "The brief's text; it must stand alone." },
                    "model": { "type": "string", "enum": Model::WORDS },
                    "effort": { "type": "string", "enum": Effort::WORDS },
                    "kind": {
                        "type": "string",
                        "description": "The task kind: it picks flow, grants, main-only. Kind `silent` still means `close: silent`."
                    },
                    "ask_close": {
                        "type": "boolean",
                        "description": "Ask the user before closing, even when the task is clean. Otherwise it closes when clean."
                    },
                    "review": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 3,
                        "description": "Planned review: 0 none, 1 light, 2 standard, 3 strict. Follow the decision table in your rules."
                    },
                    "merge": {
                        "type": "string",
                        "enum": MergeMode::WORDS,
                        "description": SPAWN_MERGE_HELP
                    },
                    "after": { "type": "string", "description": "Name of a task that must be merged first." },
                    "migration": { "type": "boolean", "description": MIGRATION_HELP },
                    "scene": { "type": "string", "description": SCENE_HELP },
                    "backlog": {
                        "type": "integer",
                        "description": concat!(
                            "The id of the backlog item this task comes from (`backlog_list`): it moves to in progress, linked to ",
                            "the task, and is done when the task merges or closes. Taken from backlog, from in progress with no live ",
                            "task, or from blocked as task_lost or partial (a respawn); refused before the task starts otherwise. ",
                            "A link refused after ",
                            "the task started leaves it running unlinked and the result says why (`backlog_unlinked`). The link ",
                            "also brings the item's planned migration, scene and allowed commands (the commands only for a kind ",
                            "that is main-only in the project).",
                        ),
                    },
                    "allow_ask": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": concat!(
                            "User-only commands the user explicitly asked this worker to run, each exactly as the user ",
                            "asked. The worker's first action is the `Allow` ask for them; it runs a command only after ",
                            "the user's tap; more than four become several asks. The kind must be main-only. A brief may ",
                            "forbid any user-only command without this (\"never run `x`\").",
                        ),
                    },
                }),
                &["project", "slug", "brief"],
            )
        },
    },
    ToolDef {
        name: "drop",
        description: "Drop a task and close it; the user's words are recorded in the event log.",
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({ "name": { "type": "string" }, "user_words": { "type": "string" } }),
                &["name", "user_words"],
            )
        },
    },
    ToolDef {
        name: "close",
        description: concat!(
            "Close a task without dropping it: a keep task, or one stuck after done. `force` finishes a task stuck in ",
            "closing whose pull requests are all merged, or a dropped one with none, and that has no live job: a worktree ",
            "the remove command refuses is then kept on disk instead of blocking the close. It is refused for any other task.",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "name": { "type": "string" },
                    "force": {
                        "type": "boolean",
                        "description": concat!(
                            "Finish a task stuck in closing whose pull requests are all merged, or a dropped one with none, ",
                            "and that has no live job.",
                        ),
                    },
                }),
                &["name"],
            )
        },
    },
    ToolDef {
        name: "answer",
        description: concat!(
            "Pass on the user's answer to an ask the tick raised (the inbox lists it with its id and options, and no ",
            "session's dialog takes it), such as keeping or deleting a closing task's worktree. Ask the user first with ",
            "AskUserQuestion, offering the ask's own options, and pass on only the option the user picked: never choose ",
            "for the user, least of all `Delete`. `choice` is the option's number from 1 or its whole text. The answer ",
            "is recorded as yours and carried out at once.",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "ask": { "type": "integer", "description": "The ask's id. Omit it when exactly one such ask waits." },
                    "choice": { "type": "string", "description": "The option the user picked: its number from 1 or its text." },
                }),
                &["choice"],
            )
        },
    },
    ToolDef {
        name: "queue",
        description: "Put these queued tasks first, in this order, and start every queued task that fits.",
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({ "order": { "type": "array", "items": { "type": "string" } } }),
                &[],
            )
        },
    },
    ToolDef {
        name: "clean",
        description: concat!(
            "Remove the worktrees of merged and closed tasks (through each project's own remove command, never a dirty ",
            "one) and Claude Code agent worktrees whose agent is gone and whose work landed; list the ones left and why. ",
            "`gc` also runs plain `git gc` in each main checkout where no main-only job or task runs. Use it for cleanup ",
            "instead of handing deletions to the user.",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "dry_run": { "type": "boolean", "description": "Report the plan and change nothing." },
                    "gc": { "type": "boolean", "description": "Also run `git gc` where the main checkout is quiet." },
                }),
                &[],
            )
        },
    },
    ToolDef {
        name: "reap",
        description: concat!(
            "End what ended sessions left running (the processes their launcher and claude started) and orphaned tail ",
            "and bash idle for over 10 minutes; never claude, me-studio, headwork or a registered job, nor what they ",
            "started. Lists what it ended and what it left. Use it for orphan processes instead of handing kills to the user.",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({ "dry_run": { "type": "boolean", "description": "Report what would be ended and end nothing." } }),
                &[],
            )
        },
    },
    ToolDef {
        name: "update",
        description: concat!(
            "Install headwork's newest release (or the release `to` names, newer or older) through `headwork update`: ",
            "a detached run that checks the download, smoke-tests it on a copy of the store, installs it and hands over ",
            "to the new build; this returns at once with its pid, and the event log and `headwork doctor` show how it ",
            "ended. `dry_run` answers here with the decision and changes nothing. Updates normally start by themselves ",
            "after a headwork task closes; use this when the user asks, or for a rollback with `to`.",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "to": { "type": "string", "description": "A release tag such as v0.1.7: install it, newer or older." },
                    "dry_run": { "type": "boolean", "description": "Say what an update would do and change nothing." },
                }),
                &[],
            )
        },
    },
    ToolDef {
        name: "migrate_list",
        description: concat!(
            "The migration notes of this machine's repositories (`headwork migrate list`): pending, applied, skipped, not ",
            "applicable. Apply a pending one with `headwork migrate apply <repo>/<id>` in a main-folder task.",
        ),
        roles: BOTH,
        schema: || object(json!({ "fetch": { "type": "boolean" } }), &[]),
    },
    ToolDef {
        name: "migrate_mark",
        description: "Record a migration note as applied or skipped without running it, with the reason (`headwork migrate mark`).",
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "note": { "type": "string", "description": "<repo>/<id>, or the id when only one repository has it." },
                    "state": { "type": "string", "enum": ["applied", "skipped"] },
                    "reason": { "type": "string" },
                }),
                &["note", "state", "reason"],
            )
        },
    },
    ToolDef {
        name: "backlog_list",
        description: concat!(
            "The backlog list (kept in the store): one line per item with its id, project, text, owner, ",
            "status, dates and the task spawned for it. Open items (backlog, in progress, blocked) by default.",
        ),
        roles: BOTH,
        schema: || {
            object(
                json!({
                    "project": { "type": "string" },
                    "owner": { "type": "string", "enum": BacklogOwner::WORDS },
                    "epic": { "type": "integer", "description": "Only the children of this epic." },
                    "go": { "type": "boolean", "description": "Only the items the user said go to." },
                    "status": {
                        "type": "string",
                        "enum": ["open", "backlog", "in_progress", "blocked", "done", "cancelled", "all"],
                        "description": "open (backlog, in progress and blocked) by default.",
                    },
                }),
                &[],
            )
        },
    },
    ToolDef {
        name: "backlog_add",
        description: concat!(
            "Add an item to the backlog list, last. Text that starts with ",
            "`For you` is the user's. A lead's add is a proposal: a plain item for an agent, added blocked for the user's go ",
            "(they unblock or start it in the dashboard), at most 5 per task; full brief-like text and the project it belongs to.",
        ),
        roles: BOTH,
        schema: || {
            object(
                json!({
                    "project": { "type": "string", "description": "The area heading: me-sim, headwork, me-studio, Setup, ..." },
                    "text": { "type": "string" },
                    "title": { "type": "string", "maxLength": 70, "description": TITLE_HELP },
                    "section": { "type": "string", "description": "A subheading under the project." },
                    "owner": { "type": "string", "enum": BacklogOwner::WORDS, "description": "The user for `For you` text." },
                    "not_before": { "type": "string", "description": "YYYY-MM-DD: do not start before." },
                    "due": { "type": "string", "description": "YYYY-MM-DD." },
                    "notes": { "type": "array", "items": { "type": "string" }, "description": "Sub-bullets." },
                    "after": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Items this one waits for: it is blocked until each is done. Orchestrator only.",
                    },
                    "epic": { "type": "boolean", "description": "An epic (a group of items). An exploration adds one for its picks." },
                    "parent": { "type": "integer", "description": "The epic this item belongs to; an exploration's own epic only." },
                }),
                &["project", "text"],
            )
        },
    },
    ToolDef {
        name: "backlog_depend",
        description: concat!(
            "Make a backlog item wait for others: it is blocked (`depends`) until each is done, and ",
            "freed when the last is. Refused for itself, an item not in the backlog or blocked, a blocked item that does not ",
            "return to the backlog, a cancelled dependency, and a cycle.",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer", "description": "The item that waits." },
                    "on": { "type": "array", "items": { "type": "integer" }, "description": "The items it waits for." },
                }),
                &["id", "on"],
            )
        },
    },
    ToolDef {
        name: "backlog_relate",
        description: concat!(
            "Relate two backlog items: a note line on each, `See also #N` for `see-also`, or ",
            "`Duplicate of #N` on `id` and `Duplicated by #M` on `to` for `duplicate`. Nothing else changes (cancel or merge ",
            "the copy yourself); a note already there is not added twice.",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer", "description": "The item that gets the first note." },
                    "to": { "type": "integer", "description": "The other item." },
                    "relation": { "type": "string", "enum": ["see-also", "duplicate"], "description": "`duplicate`: `id` repeats `to`." },
                }),
                &["id", "to", "relation"],
            )
        },
    },
    ToolDef {
        name: "backlog_undepend",
        description: concat!(
            "Remove a dependency of a backlog item; its dependency block is settled again: with ",
            "nothing left to wait for the item goes back to what it was, else it is blocked for the dependency that still ",
            "waits (`dep_cancelled` while one is cancelled).",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer", "description": "The item that waited." },
                    "on": { "type": "integer", "description": "The item it no longer waits for." },
                }),
                &["id", "on"],
            )
        },
    },
    ToolDef {
        name: "backlog_done",
        description: concat!(
            "Mark a backlog item no live task works on done today, with a note. An item a task works on ",
            "is finished by headwork when the task merges or closes.",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer" },
                    "note": { "type": "string", "description": "What was done." },
                }),
                &["id"],
            )
        },
    },
    ToolDef {
        name: "backlog_start",
        description: concat!(
            "Start an analyzed backlog item: backlog to in progress. Refused for an item never ",
            "analyzed (use `backlog_analyze`, or `spawn` with `backlog`), except a `For you` item, which only moves. An ",
            "analyzed plain item spawns its task from its stored plan (`spawned` names it); an analyzed epic moves and the ",
            "epic runner starts its ready children. Refused for an item whose project headwork does not run.",
        ),
        roles: ORCHESTRATOR,
        schema: || object(json!({ "id": { "type": "integer" } }), &["id"]),
    },
    ToolDef {
        name: "backlog_analyze",
        description: concat!(
            "Analyze backlog items, each on its own: spawn an `explore` analyzer linked to the item (in progress) that writes ",
            "its analysis (Summary, Verdict, Estimate, Questions) under the first `[hooks] brief_writable` folder, ",
            "`ideas/<id>-<slug>.md`; an epic's analyzer also plans its children. When the analyzer ends, the item is blocked ",
            "`decision` (\"analysis ready\") for the user's review: `backlog_unblock` starts it, `backlog_analyze` again ",
            "re-analyzes it (with the user's words as `note`), `backlog_later` parks it, `backlog_cancel` drops it. Refused ",
            "per item for an epic's child, a `For you` item, a project headwork does not run, a live task.",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "ids": { "type": "array", "items": { "type": "integer" }, "description": "The items to analyze." },
                    "note": { "type": "string", "description": "The user's words for a re-analysis, added as a note line." },
                }),
                &["ids"],
            )
        },
    },
    ToolDef {
        name: "backlog_later",
        description: concat!(
            "Park a backlog item blocked for a decision (an analysis under review) back in the backlog, its link ended. ",
            "Refused while a live task works on it.",
        ),
        roles: ORCHESTRATOR,
        schema: || object(json!({ "id": { "type": "integer" } }), &["id"]),
    },
    ToolDef {
        name: "backlog_integrate",
        description: concat!(
            "Ship an integration epic now: add its integration child on the stages done so far and move the epic's open ",
            "children (backlog or blocked) to a new follow-up epic, dependencies kept, so a feature ships in parts. Refused ",
            "while a stage is in progress or started on the epic branch, an open child holds the epic's migration, an explorer ",
            "is live, the epic's integration child has started or is done, or no stage is done. An unstarted integration ",
            "child is kept (the moved children leave its dependencies).",
        ),
        roles: ORCHESTRATOR,
        schema: || object(json!({ "epic": { "type": "integer" } }), &["epic"]),
    },
    ToolDef {
        name: "backlog_cancel",
        description: concat!(
            "Cancel a backlog item the user no longer wants, relaying the user's reason. Refused for a ",
            "done item, and while a live task works on it: drop the task first.",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer" },
                    "reason": { "type": "string", "description": "Why, in the user's words." },
                }),
                &["id", "reason"],
            )
        },
    },
    ToolDef {
        name: "backlog_block",
        description: concat!(
            "Block a backlog or in-progress item until something happens: `decision` (it needs the user's call) or `event` ",
            "(it waits for something outside), with a note; `backlog_unblock` returns it to where it was. `paused` puts an ",
            "open item off on purpose when the user says so: any open item no live task works on, blocked ones too; an epic ",
            "pauses its open children with it; items depending on it wait as `dep_paused`; only `backlog_unblock` resumes it, ",
            "to the status or block it had. Never pick, start or groom a paused item.",
        ),
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer" },
                    "reason": { "type": "string", "enum": ["decision", "event", "paused"] },
                    "note": { "type": "string", "description": "The decision, the event it waits for, or why it is paused." },
                }),
                &["id", "reason", "note"],
            )
        },
    },
    ToolDef {
        name: "backlog_unblock",
        description: concat!(
            "Take a blocked backlog item back to the status it had before its block. An item ",
            "blocked by its analysis is the user's start after the review: an epic's runner starts its children, a plain ",
            "item spawns its task from its stored plan (`spawned`).",
        ),
        roles: ORCHESTRATOR,
        schema: || object(json!({ "id": { "type": "integer" } }), &["id"]),
    },
    ToolDef {
        name: "item_block",
        description: "Block the backlog item your task works on until something outside it happens: `decision` (the \
                      user's call) or `event`, with a note; then finish with `done`. `item_unblock` takes it back.",
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "reason": { "type": "string", "enum": ["decision", "event"] },
                    "note": { "type": "string" },
                    "id": { "type": "integer", "description": "Optional." },
                }),
                &["reason", "note"],
            )
        },
    },
    ToolDef {
        name: "item_unblock",
        description: "Undo `item_block` on your task's item.",
        roles: WORKER,
        schema: || {
            object(
                json!({ "id": { "type": "integer", "description": "Optional." } }),
                &[],
            )
        },
    },
    ToolDef {
        name: "plan_list",
        description: concat!(
            "Your epic (id, text, status) and its children: id, text, status with its block, dependencies, task kind, model, ",
            "review level, whether a brief is stored, and the linked task with its state.",
        ),
        roles: WORKER,
        schema: || object(json!({}), &[]),
    },
    ToolDef {
        name: "plan_add",
        description: concat!(
            "Add a child to your epic with the brief its worker starts from (it stands alone: a `Goal:` line, what to change, ",
            "how to tell it is done; no `Writes:` line, the epic runner chooses what a child may write), its task kind ",
            "(default `code`, one the runner starts: in `[epics] kinds`, never `review`, `silent`, main-only or an ",
            "`extra_writable` kind), model and review level. It is of the epic's project unless `project` names another ",
            "one headwork runs. `after` names the items it waits for (any item); with one not done it starts blocked ",
            "(`depends`). Refused with the runner's own reason for a child it would never start.",
        ),
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "text": { "type": "string", "description": "The child's one-line text." },
                    "title": { "type": "string", "maxLength": 70, "description": TITLE_HELP },
                    "brief": { "type": "string", "description": "The full task brief." },
                    "kind": { "type": "string", "description": "The task kind, one the runner starts; `code` when absent." },
                    "model": { "type": "string", "description": PLAN_MODEL_HELP },
                    "review": { "type": "integer", "minimum": 0, "maximum": 3, "description": "The planned review level." },
                    "migration": { "type": "boolean", "description": MIGRATION_HELP },
                    "scene": { "type": "string", "description": SCENE_HELP },
                    "after": { "type": "array", "items": { "type": "integer" }, "description": "Item ids it depends on." },
                    "project": { "type": "string", "description": "A project headwork runs; the epic's when absent." },
                    "section": { "type": "string", "description": "The epic's section when absent." },
                    "owner": { "type": "string", "enum": BacklogOwner::WORDS },
                }),
                &["text", "brief"],
            )
        },
    },
    ToolDef {
        name: "plan_edit",
        description: concat!(
            "Change a child of your epic that is in the backlog or blocked and has no task yet: its text, brief, task kind, ",
            "model, review level, `migration` or `scene`, under `plan_add`'s rules (a kind the runner starts, no `Writes:` line). ",
        ),
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer" },
                    "text": { "type": "string" },
                    "brief": { "type": "string" },
                    "kind": { "type": "string" },
                    "model": { "type": "string" },
                    "review": { "type": "integer", "minimum": 0, "maximum": 3 },
                    "migration": { "type": "boolean", "description": MIGRATION_HELP },
                    "scene": { "type": "string", "description": SCENE_HELP },
                }),
                &["id"],
            )
        },
    },
    ToolDef {
        name: "plan_depend",
        description: concat!(
            "Make a child of your epic wait for each of `on` (any items, all or nothing); a child in the backlog is blocked ",
            "(`depends`) while one is not done. Refused for a cancelled dependency or a cycle.",
        ),
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer", "description": "The child that waits." },
                    "on": { "type": "array", "items": { "type": "integer" }, "description": "The items it waits for." },
                }),
                &["id", "on"],
            )
        },
    },
    ToolDef {
        name: "plan_undepend",
        description: "Remove a dependency of a child of your epic; its block is settled again.",
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer", "description": "The child that waited." },
                    "on": { "type": "integer", "description": "The item it no longer waits for." },
                }),
                &["id", "on"],
            )
        },
    },
    ToolDef {
        name: "plan_cancel",
        description: "Cancel a child of your epic that is in the backlog or blocked and no task works on.",
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer" },
                    "reason": { "type": "string", "description": "Why it is no longer part of the plan." },
                }),
                &["id"],
            )
        },
    },
    ToolDef {
        name: "plan_finish",
        description: concat!(
            "Mark your epic done: only when it needs no more work. Refused while a child is open (backlog, in progress, ",
            "blocked), naming them, except the child linked to your own task (a re-plan's), which is finished with the ",
            "epic; otherwise leave the epic in progress. On an integration epic (one with an epic branch) it does not finish ",
            "the epic: it adds the integration child, which merges the epic branch into the default branch once every ",
            "other child is done, and finishes your own child; when that child exists already, it only finishes your own.",
        ),
        roles: WORKER,
        schema: || {
            object(
                json!({ "note": { "type": "string", "description": "Why the epic is done." } }),
                &[],
            )
        },
    },
    ToolDef {
        name: "analysis_brief",
        description: concat!(
            "Store the plan of the item you analyze when one task does it: the brief its task starts from (it stands alone: ",
            "a `Goal:` line, what to change, how to tell it is done; no `Writes:` line), its task kind (default `code`), ",
            "model, review level, whether it adds a store `migration` and the me-sim `scene` it works on (a second task of the ",
            "project with a planned migration, or on the same scene, waits while one runs), under `plan_add`'s rules. ",
            "Refused for an epic. Then `analysis_finish` with verdict ",
            "`single`.",
        ),
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "brief": { "type": "string", "description": "The full task brief." },
                    "kind": { "type": "string", "description": "The task kind; `code` when absent." },
                    "model": { "type": "string", "description": PLAN_MODEL_HELP },
                    "review": { "type": "integer", "minimum": 0, "maximum": 3, "description": "The planned review level." },
                    "migration": { "type": "boolean", "description": MIGRATION_HELP },
                    "scene": { "type": "string", "description": SCENE_HELP },
                    "touches": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": concat!(
                            "Path globs the task changes (`crates/store/**`, `docs/backlog.md`; at most 20). A claim that ",
                            "overlaps a live task of the project is logged as a shadow `item-held`; nothing is refused.",
                        ),
                    },
                }),
                &["brief"],
            )
        },
    },
    ToolDef {
        name: "analysis_split",
        description: concat!(
            "Make the item you analyze an epic, once and never back, when it takes several tasks; the `plan_*` tools then ",
            "reach it: add its children with `plan_add`, then `analysis_finish` with verdict `epic`.",
        ),
        roles: WORKER,
        schema: || object(json!({}), &[]),
    },
    ToolDef {
        name: "analysis_finish",
        description: concat!(
            "Finish your analysis after the grill (your questions, then one ask headed `Go`: Go / Park / Drop): writes the ",
            "fixed headings and the user's answers into the plan file (your own sections stay), blocks the item for review, ",
            "then Go starts it (a plain item's task spawned from its plan, an epic's runner), Park moves it to the backlog ",
            "and Drop cancels it (an epic with its open children no live task works on). ",
            "Verdict `single` needs `analysis_brief`, `epic` needs `analysis_split` and children; Go with `reject` is refused.",
        ),
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "summary": { "type": "string", "description": "What the item asks for and what you found." },
                    "verdict": { "type": "string", "enum": ["single", "epic", "reject"] },
                    "estimate": { "type": "string", "description": "The size of the work and how you made the estimate." },
                    "questions": {
                        "type": "array",
                        "items": { "type": "string" },
                        "maxItems": 5,
                        "description": "Questions left open for later; normally none after the grill.",
                    },
                }),
                &["summary", "verdict", "estimate"],
            )
        },
    },
    ToolDef {
        name: "backlog_reopen",
        description: "Take a done or cancelled backlog item back to the backlog.",
        roles: ORCHESTRATOR,
        schema: || object(json!({ "id": { "type": "integer" } }), &["id"]),
    },
    ToolDef {
        name: "backlog_retry",
        description: "Respawn a blocked top-level plain backlog item whose task was lost or ended partial, as the dashboard's retry does.",
        roles: ORCHESTRATOR,
        schema: || object(json!({ "id": { "type": "integer" } }), &["id"]),
    },
    ToolDef {
        name: "backlog_edit",
        description: "Change an item (text, title, project, section, owner, dates, a note, groomed mark; the go is the user's alone).",
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer" },
                    "text": { "type": "string" },
                    "title": { "type": "string", "maxLength": 70, "description": TITLE_HELP },
                    "project": { "type": "string" },
                    "section": { "type": "string", "description": "`none` takes the item out of its section." },
                    "owner": { "type": "string", "enum": BacklogOwner::WORDS },
                    "not_before": { "type": "string", "description": "YYYY-MM-DD, or `none` to clear it." },
                    "due": { "type": "string", "description": "YYYY-MM-DD, or `none` to clear it." },
                    "append": { "type": "string", "description": "A note line to add." },
                    "groomed": { "type": "boolean", "description": "Groomed: in an approved wave (true) or not (false); open items only." },
                    "parent": { "type": "integer", "description": "Make the item a child of this epic; 0 takes it out of its epic." },
                }),
                &["id"],
            )
        },
    },
    ToolDef {
        name: "item_read",
        description: "Mark results read for the user: an item, or `all`.",
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer" },
                    "all": { "type": "boolean", "description": "Every one." },
                }),
                &[],
            )
        },
    },
    ToolDef {
        name: "item_unread",
        description: "Mark results unread again.",
        roles: ORCHESTRATOR,
        schema: || object(json!({ "id": { "type": "integer" } }), &["id"]),
    },
    ToolDef {
        name: "rules",
        description: "The rules added at run time that are still active.",
        roles: ORCHESTRATOR,
        schema: || object(json!({}), &[]),
    },
    ToolDef {
        name: "rule_add",
        description: "Add a soft rule for `global`, `orchestrator`, `worker` or a project; every session gets it on its next prompt.",
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({ "scope": { "type": "string" }, "text": { "type": "string" } }),
                &["scope", "text"],
            )
        },
    },
    ToolDef {
        name: "rule_retire",
        description: "Retire a rule added with rule_add; every session gets the change on its next prompt.",
        roles: ORCHESTRATOR,
        schema: || object(json!({ "id": { "type": "integer" } }), &["id"]),
    },
    ToolDef {
        name: "report",
        description: "Report progress. `blocked` and `done` let you end a turn unfinished; `review` with `pr` moves the \
                      task to in_review.",
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "status": { "type": "string", "enum": STATUSES },
                    "summary": { "type": "string" },
                    "links": { "type": "array", "items": { "type": "string" } },
                    "pr": {
                        "type": "string",
                        "description": "Pull request URL; for status review.",
                    },
                }),
                &["status", "summary"],
            )
        },
    },
    ToolDef {
        name: "done",
        description: "Finish the task through the checked close: merge, then this session, pane and worktree close. Refused \
                      while a pull request is open, a question waits on the user, a job runs, or no report is on the \
                      ticket (a `report` output from `item_output_add`, or the `report` tool sent as `done` or `blocked`). \
                      A lead whose task is not clean asks the user a `Close` AskUserQuestion first.",
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "summary": { "type": "string", "description": "What was built, test results, pull request links." },
                    "outcome": {
                        "type": "string",
                        "enum": TaskOutcome::WORDS,
                        "description": "`partial` blocks the backlog item instead of finishing it; say what is left in `summary`.",
                    },
                    "scenes": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Scene ids made; required when the project's `done_check` applies."
                    }
                }),
                &[],
            )
        },
    },
    ToolDef {
        name: "recap",
        description: "Write what a new session needs to carry on without this conversation: done and left, decisions and \
                      why, open questions, the next step, files, branches, pull requests, what runs, standing constraints. \
                      A park asks for it; a resume starts from it.",
        roles: BOTH,
        schema: || object(json!({ "text": { "type": "string" } }), &["text"]),
    },
    ToolDef {
        name: "job_register",
        description: "Register a long process you started so a park can stop it and a resume restart it. Policies and \
                      `gate` as for job_start; a `gate` job warns when the pid holds no slot.",
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "label": { "type": "string" },
                    "argv": { "type": "array", "items": { "type": "string" }, "description": "The command that restarts it." },
                    "pid": { "type": "integer" },
                    "cwd": { "type": "string", "description": "Your folder when absent." },
                    "park_policy": { "type": "string", "enum": ParkPolicy::WORDS },
                    "checkpoint_path": { "type": "string" },
                    "restart": { "type": "boolean", "description": "Default true." },
                    "gate": { "type": "string", "enum": GateClass::WORDS },
                }),
                &["label", "argv"],
            )
        },
    },
    ToolDef {
        name: "job_start",
        description: "Start a long process (training run, render) detached and registered, so it survives your turn; use \
                      this, not a background shell. Park policy: `checkpoint` waits for a fresh `checkpoint_path` file, \
                      `rerun` stops now and restarts, `finish` runs on. A `gate` (cpu, gpu) waits for a slot first.",
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "label": { "type": "string" },
                    "argv": { "type": "array", "items": { "type": "string" }, "description": "Program first." },
                    "cwd": { "type": "string", "description": "Your folder when absent." },
                    "park_policy": { "type": "string", "enum": ParkPolicy::WORDS },
                    "checkpoint_path": { "type": "string" },
                    "restart": { "type": "boolean", "description": "Default true." },
                    "gate": { "type": "string", "enum": GateClass::WORDS },
                }),
                &["label", "argv"],
            )
        },
    },
    ToolDef {
        name: "helper_tab",
        description: "Open a short-lived helper agent (such as `claude -p ...`) as a tab in your workspace. In-process \
                      subagents need no tab.",
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "argv": { "type": "array", "items": { "type": "string" }, "description": "Program first." },
                    "cwd": { "type": "string" },
                }),
                &["argv"],
            )
        },
    },
    ToolDef {
        name: "worktree_add",
        description: "Make a helper worktree beside your own; the slug is also its branch. Removed when your task closes. \
                      Never make worktrees by hand.",
        roles: WORKER,
        schema: || {
            object(
                json!({ "slug": { "type": "string", "description": "kebab-case, such as `press-shapes`." } }),
                &["slug"],
            )
        },
    },
    ToolDef {
        name: "part_spawn",
        description: "A lead's tool: start a part, a session of its own for one piece of your task, as a tab in your \
                      workspace. Its task is `<your slug>-<slug>` in your project. Parts are limited only by the machine and \
                      project slots (and `[leads] max_parts` when the user sets it); one that does not fit waits in the queue right \
                      behind you. Fable needs the user's approval.",
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "slug": { "type": "string", "description": "The part's own kebab-case word, such as `review`." },
                    "brief": { "type": "string", "description": "The part's brief; it must stand alone." },
                    "model": {
                        "type": "string",
                        "enum": Model::WORDS,
                        "description": "Omit for Sonnet; your own model is never passed down. Opus needs `opus_reason`.",
                    },
                    "opus_reason": {
                        "type": "string",
                        "description": concat!(
                            "Why this part needs Opus (new architecture, publishing or ledger code, security, ",
                            "concurrency, audit, plan); recorded."
                        ),
                    },
                    "after": {
                        "type": "string",
                        "description": "Another part of yours (its word or full name) whose pull request must merge first.",
                    },
                    "migration": { "type": "boolean", "description": MIGRATION_HELP },
                    "scene": { "type": "string", "description": SCENE_HELP },
                    "project": {
                        "type": "string",
                        "description": "Only your own project; another project's work is proposed with `backlog_add`.",
                    },
                    "ask_close": {
                        "type": "boolean",
                        "description": "Ask the user before closing, even when the task is clean. Otherwise it closes when clean."
                    },
                    "review": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 3,
                        "description": "Planned review: 0 none, 1 light, 2 standard, 3 strict. Follow the decision table in your rules."
                    },
                    "merge": {
                        "type": "string",
                        "enum": MergeMode::WORDS,
                        "description": SPAWN_MERGE_HELP
                    },
                    "allow_ask": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": concat!(
                            "User-only commands the user explicitly asked this part to run, each exactly as asked; only ",
                            "commands the user allowed you, its lead. The part's first action is the `Allow` ask for them: ",
                            "the user taps again in its tab. Its brief may name only those user-only commands too, and ",
                            "a part that names one runs in the main checkout under your kind, so only while you run there.",
                        ),
                    },
                }),
                &["slug", "brief"],
            )
        },
    },
    ToolDef {
        name: "review_start",
        description: "A lead's or part's tool: start the review the user asked for with `review <level>` in your tab. \
                      It pins your HEAD (commit everything first), makes a read-only worktree for it and starts the \
                      reviewer lead as a part `review` (a part's beside it). Refused when the user asked for none.",
        roles: WORKER,
        schema: || object(json!({}), &[]),
    },
    ToolDef {
        name: "review_resolve",
        description: "A lead's or part's tool: answer every finding the reviewer lead sent you, after committing the fixes. Each \
                      item is the finding's number, `fixed` (note: the commit) or `disputed` (note: the reason; at \
                      level 2 and 3 with evidence; cite the brief or a user decision as `file:line` in the note). A finding \
                      the reviewer kept is fixed, never disputed again. It pins your new HEAD for the re-check.",
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "integer" },
                                "action": { "type": "string", "enum": ["fixed", "disputed"] },
                                "note": { "type": "string" },
                            },
                            "required": ["id", "action", "note"],
                        },
                    },
                }),
                &["items"],
            )
        },
    },
    ToolDef {
        name: "review_next",
        description: "A reviewer lead's tool: the nodes of your review that may start now, each with its model and the \
                      exact prompt for its fresh subagent; they are marked running. Empty while running nodes hold \
                      the rest back; `next` says what to do.",
        roles: WORKER,
        schema: || object(json!({}), &[]),
    },
    ToolDef {
        name: "review_node_done",
        description: "A reviewer lead's tool: hand back one node's result. A plain node gives `findings` (a list of \
                      {file, line, severity, summary, scenario}; empty when it found nothing); a verify instance gives \
                      `item` as `review_next` handed it out, and `verdict` when it checked one finding or `verdicts` \
                      (one {id, verdict} per finding of its `checks`) when it checked several; a subagent that failed \
                      gives `failed` with why.",
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "node": { "type": "string" },
                    "item": { "type": "integer" },
                    "findings": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "file": { "type": ["string", "null"] },
                                "line": { "type": ["integer", "null"] },
                                "severity": { "type": "string", "enum": ["important", "nit", "doubt"] },
                                "summary": { "type": "string" },
                                "scenario": { "type": "string" },
                            },
                            "required": ["severity", "summary", "scenario"],
                        },
                    },
                    "verdict": { "type": "string", "enum": ["confirmed", "plausible", "rejected"] },
                    "verdicts": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "integer" },
                                "verdict": { "type": "string", "enum": ["confirmed", "plausible", "rejected"] },
                                "evidence": { "type": "string" },
                            },
                            "required": ["id", "verdict"],
                        },
                    },
                    "failed": { "type": "string" },
                }),
                &["node"],
            )
        },
    },
    ToolDef {
        name: "review_deliver",
        description: "A reviewer lead's tool: once every node of the round is over, mark the findings that go on as \
                      delivered and get them numbered, with the implementing lead's address to send them to.",
        roles: WORKER,
        schema: || object(json!({}), &[]),
    },
    ToolDef {
        name: "review_verdict",
        description: "A reviewer lead's tool: record your re-check of every fixed or disputed finding, from one batched \
                      re-check subagent per resolve call: `fix` accepted or rejected, or `dispute` accepts, keeps or cited, \
                      with a note (`cited` needs `citation`, the \
                      `file:line` you confirmed). headwork applies the level's dispute rule and says what comes next.",
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "integer" },
                                "fix": { "type": "string", "enum": ["accepted", "rejected"] },
                                "dispute": { "type": "string", "enum": ["accepts", "keeps", "cited"] },
                                "citation": { "type": "string" },
                                "note": { "type": "string" },
                            },
                            "required": ["id"],
                        },
                    },
                }),
                &["items"],
            )
        },
    },
    ToolDef {
        name: "review_finish",
        description: "A reviewer lead's tool: finish the review once nothing is left to fix, re-check, ask or run; \
                      then tell the implementing lead the outcome and close yourself with `done`.",
        roles: WORKER,
        schema: || object(json!({}), &[]),
    },
    ToolDef {
        name: "part_drop",
        description: "A lead's tool: drop one of your parts and close it.",
        roles: WORKER,
        schema: || {
            object(
                json!({
                    "name": { "type": "string", "description": "The part's word or full task name." },
                    "reason": { "type": "string", "description": "Why, for the event log." },
                }),
                &["name"],
            )
        },
    },
    ToolDef {
        name: "job_status",
        description: "The registered jobs that are not over: your own for a worker, all for the orchestrator.",
        roles: BOTH,
        schema: || object(json!({}), &[]),
    },
    ToolDef {
        name: "job_stop",
        description: "Stop one of your registered jobs now and record it as stopped.",
        roles: WORKER,
        schema: || object(json!({ "id": { "type": "integer" } }), &["id"]),
    },
    ToolDef {
        name: "job_forget",
        description: "Mark a job over without touching any process (it ended unseen, or its pid is reused). Workers: own jobs.",
        roles: BOTH,
        schema: || {
            object(
                json!({
                    "id": { "type": "integer" },
                    "reason": { "type": "string", "description": "Why the job is over; it goes into the log." },
                }),
                &["id", "reason"],
            )
        },
    },
    ToolDef {
        name: "park",
        description: "Park the machine before a restart: every session writes a recap, jobs stop at a checkpoint, the \
                      panes close, and last it closes you (`/exit`, so your Remote Control session is archived) \
                      unless `keep_orchestrator`; the resume opens a new orchestrator from your recap. It runs in the \
                      background and answers `{started, pid, log, read}`, plus `warning` when the start's event could \
                      not be logged: read `board` for the machine mode and the `log` \
                      file for the run's output. It is refused when the machine is parked or resuming, or while \
                      another park runs or is starting. Write your own recap first, in the same turn: the \
                      park takes it as yours; without one it asks you for it. The park notice and the \
                      mechanical recap name each backlog item in progress with its task: put them in your recap, so \
                      the resume's `## Backlog` section reads against it.",
        roles: ORCHESTRATOR,
        schema: || {
            object(
                json!({
                    "deadline_s": {
                        "type": "integer",
                        "description": "Seconds to wait for recaps and checkpoints; 300 when absent.",
                    },
                    "keep_orchestrator": {
                        "type": "boolean",
                        "description": "Leave this orchestrator session running for the restart to end; false when absent.",
                    },
                }),
                &[],
            )
        },
    },
    ToolDef {
        name: "resume",
        description: "Bring parked sessions back after a restart and restart jobs. It runs in the background and \
                      writes a summary file.",
        roles: ORCHESTRATOR,
        schema: || object(json!({}), &[]),
    },
];

#[expect(
    clippy::needless_pass_by_value,
    reason = "call sites build the properties inline with json!"
)]
fn object(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required })
}

/// The server: a store, the environment commands act in, and who is calling.
#[derive(Debug)]
pub struct Server<'a> {
    store: &'a mut Store,
    env: Env<'a>,
    git: &'a dyn GitHost,
    identity: Identity,
    closing: Option<Task>,
}

/// Reads newline-delimited JSON-RPC requests and writes each response `respond` gives, flushed. A line that is not
/// JSON gets a parse error.
///
/// # Errors
///
/// Fails when reading or writing fails, or when `respond` fails.
pub fn serve_lines(
    input: impl BufRead,
    mut output: impl Write,
    mut respond: impl FnMut(&Value) -> Result<Option<Value>>,
) -> Result<()> {
    for line in input.lines() {
        let line = line.context("reading a request")?;
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(message) => respond(&message)?,
            Err(error) => Some(failure(
                &Value::Null,
                -32700,
                &format!("parse error: {error}"),
            )),
        };
        if let Some(response) = response {
            writeln!(output, "{response}").context("writing a response")?;
            output.flush().context("flushing a response")?;
        }
    }
    Ok(())
}

impl<'a> Server<'a> {
    /// A server for one session. `env.actor` is replaced by the role's actor.
    #[must_use]
    pub const fn new(
        store: &'a mut Store,
        mut env: Env<'a>,
        git: &'a dyn GitHost,
        identity: Identity,
    ) -> Self {
        env.actor = identity.actor();
        Self {
            store,
            env,
            git,
            identity,
            closing: None,
        }
    }

    /// Reads requests line by line from `input` and writes each response as one line to `output`, until `input` ends.
    /// A `done` call closes the session only after its response is written.
    ///
    /// # Errors
    ///
    /// Fails when reading or writing fails.
    pub fn serve(&mut self, input: impl BufRead, output: impl Write) -> Result<()> {
        serve_lines(input, output, |message| {
            let response = self.handle(message);
            self.finish_pending()?;
            Ok(response)
        })
    }

    /// Answers one JSON-RPC message; notifications get no answer.
    pub fn handle(&mut self, message: &Value) -> Option<Value> {
        let id = message.get("id").cloned()?;
        let method = message.get("method").and_then(Value::as_str)?;
        let params = message.get("params").unwrap_or(&Value::Null);
        Some(match method {
            "initialize" => success(&id, &self.initialize(params)),
            "ping" => success(&id, &json!({})),
            "tools/list" => success(&id, &json!({ "tools": self.listed() })),
            "tools/call" => success(&id, &self.call(params)),
            other => failure(&id, -32601, &format!("method not found: {other}")),
        })
    }

    /// Closes the task a `done` call finished, now that its response is out. A no-op otherwise.
    ///
    /// # Errors
    ///
    /// Fails when the close fails.
    pub fn finish_pending(&mut self) -> Result<()> {
        let Some(task) = self.closing.take() else {
            return Ok(());
        };
        let report = end_closing(
            self.store,
            &self.env,
            task.id,
            self.identity.session(),
            OwnExit::Here,
        )?;
        if !report.left_to_launcher() {
            pump(self.store, &self.env, self.git)?;
        }
        Ok(())
    }

    #[expect(clippy::unused_self, reason = "kept beside the other handlers")]
    fn initialize(&self, params: &Value) -> Value {
        let version = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(PROTOCOL_VERSION);
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": true } },
            "serverInfo": { "name": "headwork", "version": env!("CARGO_PKG_VERSION") },
        })
    }

    fn listed(&self) -> Vec<Value> {
        let Some((_, role)) = self.identity.managed() else {
            return Vec::new();
        };
        let lead = self.is_lead();
        let under_review = self.is_reviewed();
        let reviewer = self.is_reviewer();
        let sees_backlog = role == Role::Orchestrator || self.is_explorer() || lead;
        let plans = self.epic_explorer().ok().flatten().is_some();
        let analyzes = self.analyzer_task().ok().flatten().is_some();
        TOOLS
            .iter()
            .filter(|tool| tool.roles.contains(&role))
            .filter(|tool| lead || !LEAD_TOOLS.contains(&tool.name))
            .filter(|tool| under_review || !REVIEWED_TOOLS.contains(&tool.name))
            .filter(|tool| reviewer || !REVIEWER_TOOLS.contains(&tool.name))
            .filter(|tool| sees_backlog || !EXPLORER_TOOLS.contains(&tool.name))
            .filter(|tool| plans || !EPIC_TOOLS.contains(&tool.name))
            .filter(|tool| analyzes || !ANALYSIS_TOOLS.contains(&tool.name))
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": (tool.schema)(),
                })
            })
            .collect()
    }

    fn call(&mut self, params: &Value) -> Value {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        match self.dispatch(name, &args) {
            Ok(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
            Err(error) => {
                json!({ "content": [{ "type": "text", "text": format!("{error:#}") }], "isError": true })
            }
        }
    }

    /// Runs one tool for the calling session as the MCP server would, the way the CLI fallback for `report` and `recap`
    /// does when the server is unreachable: the same role check, the same store writes, the reply text.
    ///
    /// # Errors
    ///
    /// Fails when the caller is not a managed session, the tool is not its role's, or the tool refuses.
    pub fn run_tool(&mut self, name: &str, args: &Value) -> Result<String> {
        let reply = self.dispatch(name, args);
        self.finish_pending()?;
        reply
    }

    #[expect(clippy::too_many_lines, reason = "one arm per tool")]
    fn dispatch(&mut self, name: &str, args: &Value) -> Result<String> {
        let Some((session, role)) = self.identity.managed() else {
            bail!("this session is not managed by headwork: its tools are unavailable");
        };
        let session = session.to_owned();
        let tool = TOOLS
            .iter()
            .find(|tool| tool.name == name)
            .ok_or_else(|| anyhow!("unknown tool `{name}`"))?;
        if !tool.roles.contains(&role) {
            bail!(
                "`{name}` is a tool of the {} role; you are the {role}",
                tool.roles[0]
            );
        }
        if LEAD_TOOLS.contains(&name) && !self.is_lead() {
            bail!("`{name}` is a lead's tool; your task is not a lead");
        }
        if REVIEWED_TOOLS.contains(&name) && !self.is_reviewed() {
            bail!(
                "`{name}` is a tool of a lead or a part under review; your task is neither, or is a review"
            );
        }
        if REVIEWER_TOOLS.contains(&name) && !self.is_reviewer() {
            bail!("`{name}` is a reviewer lead's tool; your task is not a review");
        }
        self.check_explorer_tool(name, role)?;
        if ITEM_FIELD_TOOLS.contains(&name) && args.get("allow_ask").is_some() {
            bail!("{}", headwork_store::ALLOW_ASK_USER_ONLY);
        }
        if SANDBOX_REFUSED_TOOLS.contains(&name) {
            super::sandbox::refuse_outside(self.env.home, &format!("the `{name}` tool"))?;
        }
        match name {
            plan if EPIC_TOOLS.contains(&plan) => self.epic_tool(plan, args),
            analysis if ANALYSIS_TOOLS.contains(&analysis) => self.analysis_tool(analysis, args),
            "board" => self.board(&session, role, args),
            "inbox" => self.inbox(&session, role),
            "item_show" => {
                let mut view = self.store.item_view(backlog_id(args)?)?;
                super::outputs::mark_missing(&mut view.outputs);
                super::dep_view::annotate(self.store, &mut view)?;
                super::review_reopen::annotate(self.store, &mut view.reviews)?;
                let mut shown = serde_json::to_value(&view)?;
                shown["outputs"] =
                    serde_json::to_value(super::outputs::OutputsDigest::of(&view.outputs))?;
                to_text(&shown)
            }
            "item_output_show" => {
                let id = backlog_id(args)?;
                let mut output = self.store.output(id).map_err(|error| {
                    if matches!(error, StoreError::UnknownOutput(_)) {
                        anyhow!("item_output_show: no output {id}")
                    } else {
                        anyhow!(error)
                    }
                })?;
                output.missing = super::outputs::file_missing(&output);
                to_text(&output)
            }
            "item_output_list" => {
                let mut found = self.store.item_outputs(backlog_id(args)?)?;
                super::outputs::mark_missing(&mut found);
                to_text(&found)
            }
            "item_output_add" => self.item_output_add(&session, role, args),
            "status" => self.status(args),
            "usage" => self.usage(args),
            "part_spawn" | "part_drop" | "review_start" | "review_resolve" => {
                self.lead_tool(name, &session, args)
            }
            "review_next" | "review_node_done" | "review_deliver" | "review_verdict"
            | "review_finish" => self.reviewer_tool(name, &session, args),
            "spawn" => self.spawn(args),
            "drop" => self.drop_task(args),
            "close" => self.close_task(args),
            "answer" => self.answer(args),
            "queue" => self.queue(args),
            "clean" => self.clean(args),
            "reap" => {
                let options = super::reap::ReapOptions {
                    dry_run: flag(args, "dry_run"),
                };
                to_text(&super::reap::reap(self.store, &self.env, options)?)
            }
            "rules" => to_text(&self.store.active_rules()?),
            "rule_add" => self.rule_add(args),
            "rule_retire" => self.rule_retire(args),
            "report" => {
                let task = self.own_task(&session)?;
                self.report(&session, &task, args)
            }
            "done" => {
                let task = self.own_task(&session)?;
                self.done(&session, task, args)
            }
            "recap" => {
                let task = match role {
                    Role::Orchestrator => None,
                    Role::Worker => Some(self.own_task(&session)?),
                };
                self.recap(&session, task.as_ref(), args)
            }
            "job_register" => {
                let task = self.own_task(&session)?;
                self.job_register(&session, &task, args)
            }
            "job_start" => {
                let task = self.own_task(&session)?;
                let registration = registration(args)?;
                to_text(&jobs::start(
                    self.store,
                    &self.env,
                    &task,
                    &session,
                    &registration,
                )?)
            }
            "helper_tab" => self.helper_tab(&session, args),
            "worktree_add" => {
                let task = self.own_task(&session)?;
                let slug = text(args, "slug")?;
                to_text(&super::helpers::add(self.store, &self.env, &task, &slug)?)
            }
            "job_status" => self.job_status(&session, role),
            "job_stop" => {
                let task = self.own_task(&session)?;
                self.job_stop(&task, args)
            }
            "job_forget" => self.job_forget(&session, role, args),
            "update" => self.update(args),
            "migrate_list" => self.migrate_list(args),
            "migrate_mark" => self.migrate_mark(args),
            "item_block" | "item_unblock" => self.item_tool(name, &session, args),
            "item_read" => {
                let target = if flag(args, "all") {
                    super::unread::ReadTarget::All
                } else {
                    super::unread::ReadTarget::Item(backlog_id(args)?)
                };
                let changed = super::unread::read(self.store, self.identity.actor(), target)?;
                to_text(&json!({ "read": changed }))
            }
            "item_unread" => {
                let item =
                    super::unread::unread(self.store, self.identity.actor(), backlog_id(args)?)?;
                to_text(&json!({ "unread": [item.id] }))
            }
            backlog if backlog.starts_with("backlog_") => self.backlog_tool(backlog, args),
            "park" => {
                self.park_admissible()?;
                self.start_detached("park", args)
            }
            "resume" => self.start_detached("resume", args),
            other => bail!("unknown tool `{other}`"),
        }
    }

    fn clean(&mut self, args: &Value) -> Result<String> {
        let options = super::clean::CleanOptions {
            dry_run: flag(args, "dry_run"),
            gc: flag(args, "gc"),
        };
        to_text(&super::clean::clean(self.store, &self.env, options)?)
    }

    fn lead_tool(&mut self, name: &str, session: &str, args: &Value) -> Result<String> {
        let lead = self.own_task(session)?;
        match name {
            "part_spawn" => self.part_spawn(&lead, args),
            "part_drop" => self.part_drop(&lead, args),
            "review_start" => to_text(&super::review::start(self.store, &self.env, &lead)?),
            "review_resolve" => {
                let items: Vec<review_loop::Resolve> = items(args)?;
                to_text(&review_loop::resolve(self.store, &self.env, &lead, &items)?)
            }
            other => bail!("unknown tool `{other}`"),
        }
    }

    fn reviewer_tool(&mut self, name: &str, session: &str, args: &Value) -> Result<String> {
        let part = self.own_task(session)?;
        if name == "review_next" {
            self.note_connected(&part, session)?;
        }
        match name {
            "review_next" => to_text(&review_loop::next(self.store, &self.env, &part)?),
            "review_node_done" => {
                let done: review_loop::NodeDone =
                    serde_json::from_value(args.clone()).map_err(|error| {
                        anyhow!("the node's result does not have the expected shape: {error}")
                    })?;
                Ok(review_loop::node_done(self.store, &self.env, &part, &done)?)
            }
            "review_deliver" => to_text(&review_loop::deliver(self.store, &self.env, &part)?),
            "review_verdict" => {
                let items: Vec<review_loop::Verdict> = items(args)?;
                to_text(&review_loop::verdict(self.store, &self.env, &part, &items)?)
            }
            "review_finish" => to_text(&review_loop::finish(self.store, &self.env, &part)?),
            other => bail!("unknown tool `{other}`"),
        }
    }

    fn note_connected(&self, part: &Task, session: &str) -> Result<()> {
        if self
            .store
            .session_event(session, super::review_watch::EVENT_CONNECTED)?
            .is_some()
        {
            return Ok(());
        }
        let review = self
            .store
            .open_review_of_part(part.id)?
            .map(|review| review.id);
        self.store.append_event(
            self.identity.actor(),
            Some(part.id),
            Some(session),
            super::review_watch::EVENT_CONNECTED,
            &json!({ "review": review, "session": session }),
        )?;
        Ok(())
    }

    fn check_explorer_tool(&self, name: &str, role: Role) -> Result<()> {
        if role == Role::Worker
            && EXPLORER_TOOLS.contains(&name)
            && !self.is_explorer()
            && !self.is_lead()
        {
            bail!(
                "`{name}` is an orchestrator's tool, an explorer's (a task of kind `explore`) and a lead's; your task is none of them"
            );
        }
        Ok(())
    }

    /// The calling session's task and the epic it explores, when it is an epic explorer: an analyzer of a plain item is
    /// none, so the `plan_*` tools never reach it and `plan_finish` never finishes a plain item.
    fn epic_explorer(&self) -> Result<Option<(Task, i64)>> {
        let Some((session, Role::Worker)) = self.identity.managed() else {
            return Ok(None);
        };
        let Some(id) = self
            .store
            .hook_session(session)?
            .filter(|row| row.role == Role::Worker)
            .and_then(|row| row.task_id)
        else {
            return Ok(None);
        };
        let task = self.store.task(id)?;
        Ok(super::epic::explored_epic(self.store, &task)?.map(|epic| (task, epic)))
    }

    /// The calling session's task when it is an item's analyzer ([`super::analysis::Analyzer::of`]), whatever its item's
    /// status: the tools check that at each call.
    fn analyzer_task(&self) -> Result<Option<Task>> {
        let Some((session, Role::Worker)) = self.identity.managed() else {
            return Ok(None);
        };
        let Ok(task) = self.own_task(session) else {
            return Ok(None);
        };
        let analyzes = super::analysis::Analyzer::of(self.store, &task)?.is_some();
        Ok(analyzes.then_some(task))
    }

    fn analysis_tool(&mut self, name: &str, args: &Value) -> Result<String> {
        use super::analysis::{self, Analyzer};
        let task = self.analyzer_task()?;
        let Some(analyzer) = task
            .as_ref()
            .map(|task| Analyzer::of(self.store, task))
            .transpose()?
            .flatten()
        else {
            bail!(
                "`{name}` is an analyzer's tool (a task of kind `explore` that `backlog analyze` spawned for an item); your task is not one"
            );
        };
        match name {
            "analysis_brief" => to_text(&analysis::brief(
                self.store,
                &self.env,
                &analyzer,
                &text(args, "brief")?,
                &plan_fields(args)?,
                &strings(args, "touches")?,
            )?),
            "analysis_split" => to_text(&analysis::split(self.store, &self.env, &analyzer)?),
            "analysis_finish" => {
                let verdict: headwork_core::backlog::Verdict =
                    text(args, "verdict")?.trim().parse().map_err(|error| {
                        anyhow!("`verdict` must be `single`, `epic` or `reject`: {error}")
                    })?;
                let report = headwork_core::backlog::AnalysisReport::new(
                    &text(args, "summary")?,
                    &text(args, "estimate")?,
                    &strings(args, "questions")?,
                )?;
                to_text(&analysis::finish(
                    self.store, &self.env, self.git, &analyzer, &report, verdict,
                )?)
            }
            other => bail!("unknown tool `{other}`"),
        }
    }

    fn epic_tool(&mut self, name: &str, args: &Value) -> Result<String> {
        use super::epic::{self, Explorer, PlanAdd, PlanFields};
        let Some((task, epic_id)) = self.epic_explorer()? else {
            bail!(
                "`{name}` is an epic explorer's tool (a task of kind `explore`, not a part, spun up for an epic); your task is not one"
            );
        };
        let explorer = Explorer {
            task: &task,
            epic: epic_id,
        };
        let optional = |key| args.get(key).and_then(Value::as_str).map(str::to_owned);
        let fields = || -> Result<PlanFields> {
            Ok(PlanFields {
                brief: optional("brief"),
                kind: optional("kind"),
                model: optional("model"),
                review: match args.get("review") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(
                        value
                            .as_u64()
                            .ok_or_else(|| anyhow!("`review` must be 0, 1, 2 or 3"))?,
                    ),
                },
                migration: migration_arg(args)?,
                scene: scene_arg(args)?,
            })
        };
        match name {
            "plan_list" => to_text(&epic::list(self.store, &explorer)?),
            "plan_add" => {
                let request = PlanAdd {
                    text: text(args, "text")?,
                    title: optional("title"),
                    plan: PlanFields {
                        brief: Some(text(args, "brief")?),
                        ..fields()?
                    },
                    after: ids(args, "after")?,
                    project: optional("project"),
                    section: optional("section"),
                    owner: optional("owner").as_deref().map(str::parse).transpose()?,
                };
                to_text(&epic::add(self.store, &self.env, &explorer, request)?)
            }
            "plan_edit" => to_text(&epic::edit(
                self.store,
                &self.env,
                &explorer,
                backlog_id(args)?,
                optional("text"),
                &fields()?,
            )?),
            "plan_depend" => {
                let on = ids(args, "on")?;
                if on.is_empty() {
                    bail!("`on` must name at least one item id");
                }
                to_text(&epic::depend(
                    self.store,
                    &self.env,
                    &explorer,
                    backlog_id(args)?,
                    &on,
                )?)
            }
            "plan_undepend" => {
                let on = args
                    .get("on")
                    .and_then(Value::as_i64)
                    .context("`on` is an item id")?;
                to_text(&epic::undepend(
                    self.store,
                    &self.env,
                    &explorer,
                    backlog_id(args)?,
                    on,
                )?)
            }
            "plan_cancel" => to_text(&epic::cancel(
                self.store,
                &self.env,
                &explorer,
                backlog_id(args)?,
                optional("reason").as_deref(),
            )?),
            "plan_finish" => to_text(&epic::finish(
                self.store,
                &self.env,
                &explorer,
                optional("note").as_deref(),
            )?),
            other => bail!("unknown tool `{other}`"),
        }
    }

    fn is_explorer(&self) -> bool {
        match self.identity.managed() {
            Some((session, Role::Worker)) => self
                .own_task(session)
                .is_ok_and(|task| super::explore::is_explorer(&task)),
            Some(_) | None => false,
        }
    }

    /// Whether the calling session is a worker whose task can be reviewed: a lead, or a part that is no reviewer.
    fn is_reviewed(&self) -> bool {
        match self.identity.managed() {
            Some((session, Role::Worker)) => self
                .own_task(session)
                .is_ok_and(|task| super::review::reviewable(&task)),
            Some(_) | None => false,
        }
    }

    fn is_reviewer(&self) -> bool {
        match self.identity.managed() {
            Some((session, Role::Worker)) => self
                .own_task(session)
                .is_ok_and(|task| task.kind == headwork_core::config::REVIEW_KIND),
            Some(_) | None => false,
        }
    }

    fn recap(&mut self, session: &str, task: Option<&Task>, args: &Value) -> Result<String> {
        let body = text(args, "text")?;
        if body.trim().is_empty() {
            bail!("`text` is empty: write what you were doing, the next step and what runs");
        }
        let id = self.store.add_recap(
            &NewRecap {
                task_id: task.map(|task| task.id),
                session_id: Some(session),
                kind: RecapKind::Session,
                body: &body,
            },
            self.env.actor,
        )?;
        let parking = self.store.machine_mode()? == MachineMode::Parking;
        let next = match (parking, task) {
            (false, _) => "recorded",
            (true, Some(_)) => "stop now: end your turn, headwork closes this pane",
            (true, None) => {
                "recorded: tell the user when the park reports safe to restart; headwork reopens you after the restart"
            }
        };
        to_text(&json!({
            "recap": id,
            "parking": parking,
            "next": next,
        }))
    }

    fn helper_tab(&self, session: &str, args: &Value) -> Result<String> {
        let task = self.own_task(session)?;
        let registration = registration(&json!({
            "label": "helper",
            "argv": args.get("argv").cloned().unwrap_or(Value::Null),
            "cwd": args.get("cwd").cloned().unwrap_or(Value::Null),
        }))?;
        if registration.argv.is_empty() {
            bail!("`argv` is empty: name the program to run");
        }
        let mut program = registration.argv;
        if headwork_core::usage::fresh_claude(&program) {
            let helper = uuid::Uuid::new_v4().to_string();
            program.splice(1..1, ["--session-id".to_owned(), helper.clone()]);
            self.store
                .record_helper_session(task.id, &helper, &program, self.env.actor)?;
        }
        let (row, _) = self
            .store
            .session(session)?
            .ok_or_else(|| anyhow!("this session is not in headwork's store"))?;
        let workspace = super::place::helper_workspace(
            self.store,
            &self.env,
            &task,
            row.host_workspace.map(headwork_adapters::host::WorkspaceId),
        )?;
        let dir = match registration.cwd {
            Some(cwd) => std::path::PathBuf::from(cwd),
            None => self.env.task_dir(&task)?,
        };
        let surface = super::place::open_helper(&self.env, &workspace, &dir, &program)?;
        to_text(&json!({ "surface": surface.as_str(), "workspace": workspace.as_str() }))
    }

    fn job_register(&mut self, session: &str, task: &Task, args: &Value) -> Result<String> {
        let registration = registration(args)?;
        let row = jobs::register(self.store, &self.env, task, session, &registration)?;
        let warning = jobs::claim_gate(&self.env, task, &row);
        let mut value = serde_json::to_value(&row)?;
        if let (Some(warning), Some(object)) = (warning, value.as_object_mut()) {
            object.insert("warning".to_owned(), Value::String(warning));
        }
        to_text(&value)
    }

    fn job_status(&mut self, session: &str, role: Role) -> Result<String> {
        if !self.env.home.is_sandbox() {
            jobs::refresh(self.store, self.env.actor)?;
        }
        let task = if role == Role::Worker {
            Some(self.own_task(session)?.id)
        } else {
            None
        };
        let jobs = self.store.open_jobs(task)?;
        to_text(&jobs::statuses(self.env.home, self.env.config, jobs))
    }

    fn job_stop(&mut self, task: &Task, args: &Value) -> Result<String> {
        let id = args
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| anyhow!("`id` is required and must be an integer"))?;
        let job = self
            .store
            .job(id)?
            .filter(|job| job.task_id == Some(task.id))
            .ok_or_else(|| anyhow!("no job {id} of yours"))?;
        jobs::stop(self.store, &job, "stopped by its session", self.env.actor)?;
        to_text(&self.store.job(id)?)
    }

    fn job_forget(&mut self, session: &str, role: Role, args: &Value) -> Result<String> {
        let id = args
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| anyhow!("`id` is required and must be an integer"))?;
        let reason = args
            .get("reason")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("`reason` is required"))?;
        if role == Role::Worker {
            let task = self.own_task(session)?;
            self.store
                .job(id)?
                .filter(|job| job.task_id == Some(task.id))
                .ok_or_else(|| anyhow!("no job {id} of yours"))?;
        }
        to_text(&jobs::forget(self.store, id, reason, self.env.actor)?)
    }

    fn migrate_list(&self, args: &Value) -> Result<String> {
        let report = super::migrate::report(
            self.store,
            self.env.home,
            self.env.config,
            flag(args, "fetch"),
        )?;
        to_text(&report)
    }

    fn migrate_mark(&mut self, args: &Value) -> Result<String> {
        let state = headwork_core::migrate::Settled::parse(&text(args, "state")?)
            .ok_or_else(|| anyhow!("`state` is `applied` or `skipped`"))?;
        super::migrate::mark(
            self.store,
            self.env.home,
            self.env.config,
            &text(args, "note")?,
            state,
            &text(args, "reason")?,
            self.env.actor,
        )
    }

    fn backlog_list(&self, args: &Value) -> Result<String> {
        let word = |key| args.get(key).and_then(Value::as_str);
        let items = super::backlog::list(
            self.store,
            word("project"),
            word("owner").map(str::parse).transpose()?,
            word("status"),
            optional_integer(args, "epic")?,
            flag(args, "go"),
        )?;
        to_text(
            &items
                .iter()
                .map(headwork_core::backlog::BacklogItem::line)
                .collect::<Vec<_>>(),
        )
    }

    fn backlog_add(&mut self, args: &Value) -> Result<String> {
        let optional = |key| args.get(key).and_then(Value::as_str);
        let notes: Vec<String> = match args.get("notes") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_owned)
                        .context("`notes` holds lines as strings")
                })
                .collect::<Result<_>>()?,
            Some(_) => bail!("`notes` is a list of lines"),
        };
        let request = super::backlog::AddRequest {
            project: text(args, "project")?,
            text: text(args, "text")?,
            title: optional("title").map(str::to_owned),
            section: optional("section").map(str::to_owned),
            owner: optional("owner").map(str::parse).transpose()?,
            not_before: optional("not_before").map(str::parse).transpose()?,
            due: optional("due").map(str::parse).transpose()?,
            notes,
            shape: headwork_store::ItemShape {
                kind: optional_bool(args, "epic")?
                    .then_some(headwork_core::backlog::ItemKind::Epic),
                parent: optional_integer(args, "parent")?,
                after: match args.get("after") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Array(ids)) => ids
                        .iter()
                        .map(|id| id.as_i64().context("`after` holds item ids as integers"))
                        .collect::<Result<_>>()?,
                    Some(_) => bail!("`after` is a list of item ids"),
                },
                plan: headwork_store::ItemPlan::default(),
            },
        };
        if let Some((session, Role::Worker)) = self.identity.managed() {
            let task = self.own_task(session)?;
            if super::explore::is_explorer(&task) {
                return to_text(&super::explore::add(self.store, &self.env, &task, request)?);
            }
            return to_text(&super::propose::propose(
                self.store, &self.env, &task, &request,
            )?);
        }
        to_text(&super::backlog::add(self.store, &self.env, &request)?)
    }

    fn backlog_done(&mut self, args: &Value) -> Result<String> {
        let note = args.get("note").and_then(Value::as_str);
        self.backlog_move(args, Target::Done, note)
    }

    fn backlog_tool(&mut self, name: &str, args: &Value) -> Result<String> {
        match name {
            "backlog_list" => self.backlog_list(args),
            "backlog_add" => self.backlog_add(args),
            "backlog_depend" => {
                let on: Vec<i64> = args
                    .get("on")
                    .and_then(Value::as_array)
                    .context("`on` is a list of item ids")?
                    .iter()
                    .map(|id| id.as_i64().context("`on` holds item ids as integers"))
                    .collect::<Result<_>>()?;
                if on.is_empty() {
                    bail!("`on` must name at least one item id");
                }
                to_text(&super::backlog::depend(
                    self.store,
                    &self.env,
                    backlog_id(args)?,
                    &on,
                )?)
            }
            "backlog_undepend" => self.backlog_undepend(args),
            "backlog_relate" => self.backlog_relate(args),
            "backlog_done" => self.backlog_done(args),
            "backlog_edit" => self.backlog_edit(args),
            "backlog_start" => to_text(&super::backlog::start(
                self.store,
                &self.env,
                self.git,
                backlog_id(args)?,
            )?),
            "backlog_cancel" => {
                let reason = text(args, "reason")?;
                self.backlog_move(args, Target::Cancelled, Some(&reason))
            }
            "backlog_block" => {
                let reason = text(args, "reason")?.parse()?;
                let note = text(args, "note")?;
                to_text(&super::backlog::block(
                    self.store,
                    &self.env,
                    None,
                    backlog_id(args)?,
                    reason,
                    Some(&note),
                )?)
            }
            "backlog_unblock" => to_text(&super::backlog::unblock(
                self.store,
                &self.env,
                self.git,
                backlog_id(args)?,
            )?),
            "backlog_integrate" => to_text(&super::epic::integrate_now(
                self.store,
                &self.env,
                args.get("epic")
                    .and_then(Value::as_i64)
                    .context("`epic` is an epic's id")?,
            )?),
            "backlog_later" => to_text(&super::backlog::later(
                self.store,
                &self.env,
                backlog_id(args)?,
            )?),
            "backlog_analyze" => {
                let ids: Vec<i64> = args
                    .get("ids")
                    .and_then(Value::as_array)
                    .context("`ids` is a list of item ids")?
                    .iter()
                    .map(|id| id.as_i64().context("`ids` holds item ids as integers"))
                    .collect::<Result<_>>()?;
                if ids.is_empty() {
                    bail!("`ids` must name at least one item id");
                }
                let note = args.get("note").and_then(Value::as_str);
                to_text(&super::backlog::analyze(
                    self.store, &self.env, self.git, &ids, note,
                )?)
            }
            "backlog_reopen" => self.backlog_move(args, Target::Backlog, None),
            "backlog_retry" => to_text(&super::resume_backlog::retry(
                self.store,
                &self.env,
                self.git,
                backlog_id(args)?,
            )?),
            other => bail!("unknown tool `{other}`"),
        }
    }

    fn record_outcome(
        &mut self,
        task: &Task,
        session: &str,
        outcome: TaskOutcome,
        summary: Option<&str>,
    ) -> Result<Option<String>> {
        if outcome != TaskOutcome::Partial {
            return Ok(None);
        }
        let blocked = self
            .store
            .record_partial_outcome(task, session, summary, self.env.actor)?;
        Ok(Some(format!(
            concat!(
                "done recorded as partial: backlog item(s) {:?} are blocked (partial); this session, its pane ",
                "and its worktree close now"
            ),
            blocked
        )))
    }

    fn own_item(&self, task: &Task, args: &Value, status: ItemStatus) -> Result<i64> {
        if let Some(id) = args.get("id").and_then(Value::as_i64) {
            return Ok(id);
        }
        let ids: Vec<i64> = self
            .store
            .backlog_items_of_task(task.id)?
            .iter()
            .filter(|item| item.draft.status.kind() == status)
            .map(|item| item.id)
            .collect();
        match ids.as_slice() {
            [id] => Ok(*id),
            [] => bail!("your task works on no {status} backlog item"),
            _ => bail!("your task works on several {status} backlog items ({ids:?}): pass `id`"),
        }
    }

    fn item_tool(&mut self, name: &str, session: &str, args: &Value) -> Result<String> {
        let task = &self.own_task(session)?;
        let actor_task = Some(task.id);
        if name == "item_block" {
            let reason = text(args, "reason")?.parse()?;
            let note = text(args, "note")?;
            let id = self.own_item(task, args, ItemStatus::InProgress)?;
            if let Some(analyzer) = super::analysis::Analyzer::of(self.store, task)?
                && analyzer.item == id
                && analyzer.analyzing(self.store)?
            {
                bail!(
                    "#{id} is under your analysis: block it for the user's review with `analysis_finish` (the questions you \
                     could not settle go in its `questions`, or verdict `reject`)"
                );
            }
            to_text(&super::backlog::block(
                self.store,
                &self.env,
                actor_task,
                id,
                reason,
                Some(&note),
            )?)
        } else {
            let id = self.own_item(task, args, ItemStatus::Blocked)?;
            to_text(&super::backlog::move_item(
                self.store,
                &self.env,
                actor_task,
                id,
                Target::Unblock,
                None,
            )?)
        }
    }

    fn backlog_move(
        &mut self,
        args: &Value,
        target: Target,
        reason: Option<&str>,
    ) -> Result<String> {
        to_text(&super::backlog::move_item(
            self.store,
            &self.env,
            None,
            backlog_id(args)?,
            target,
            reason,
        )?)
    }

    fn backlog_undepend(&mut self, args: &Value) -> Result<String> {
        let on = args
            .get("on")
            .and_then(Value::as_i64)
            .context("`on` is an item id")?;
        to_text(&super::backlog::undepend(
            self.store,
            &self.env,
            backlog_id(args)?,
            on,
        )?)
    }

    fn backlog_relate(&mut self, args: &Value) -> Result<String> {
        let to = args
            .get("to")
            .and_then(Value::as_i64)
            .context("`to` is an item id")?;
        let relation = args
            .get("relation")
            .and_then(Value::as_str)
            .context("`relation` is `see-also` or `duplicate`")?
            .parse()?;
        to_text(&super::backlog::relate(
            self.store,
            &self.env,
            backlog_id(args)?,
            to,
            relation,
        )?)
    }

    fn backlog_edit(&mut self, args: &Value) -> Result<String> {
        let optional = |key| args.get(key).and_then(Value::as_str);
        let date = |key| -> Result<Option<Option<headwork_core::backlog::BacklogDate>>> {
            optional(key)
                .map(|word| {
                    if word == "none" {
                        Ok(None)
                    } else {
                        Ok(Some(word.parse()?))
                    }
                })
                .transpose()
        };
        let edit = headwork_store::BacklogEdit {
            text: optional("text").map(str::to_owned),
            title: optional("title").map(str::to_owned),
            project: optional("project").map(str::to_owned),
            section: optional("section").map(|word| (word != "none").then(|| word.to_owned())),
            owner: optional("owner").map(str::parse).transpose()?,
            not_before: date("not_before")?,
            due: date("due")?,
            append: optional("append").map(str::to_owned),
            added: None,
            plan: headwork_store::ItemPlan::default(),
            go: None,
            groomed: args.get("groomed").and_then(Value::as_bool),
            parent: args
                .get("parent")
                .and_then(Value::as_i64)
                .map(|epic| (epic != 0).then_some(epic)),
        };
        to_text(&super::backlog::edit(
            self.store,
            &self.env,
            backlog_id(args)?,
            &edit,
        )?)
    }

    fn update(&self, args: &Value) -> Result<String> {
        let to = match args.get("to") {
            None | Some(Value::Null) => None,
            Some(Value::String(tag)) => Some(
                headwork_core::update::Version::from_tag(tag)
                    .ok_or_else(|| anyhow!("`to` is `{tag}`, not a release tag such as v0.1.7"))?,
            ),
            Some(other) => bail!("`to` must be a release tag such as v0.1.7, not {other}"),
        };
        if flag(args, "dry_run") {
            let install_dir = self.env.home.expand(super::update::DEFAULT_DIR);
            let releases = headwork_adapters::release::Curl::discovered();
            let env = super::update::UpdateEnv {
                home: self.env.home,
                config: self.env.config,
                releases: &releases,
                builds: &super::update::SystemBuilds,
                disks: &headwork_adapters::disk::SystemDisks,
                clock: &super::update::SystemClock,
                install_dir: &install_dir,
                asset: headwork_adapters::release::asset_name()?,
                actor: self.env.actor,
                host: None,
            };
            let options = super::update::UpdateOptions {
                dry_run: true,
                wait_min: None,
                to,
            };
            return Ok(super::update::update(&env, options)?.to_string());
        }
        let mut command = vec!["update".to_owned()];
        if let Some(to) = to {
            command.extend(["--to".to_owned(), to.tag()]);
        }
        let detached = super::update::Detached {
            home: self.env.home,
            exe: self.env.exe,
        };
        let triggered = super::update::trigger(
            self.store,
            &detached,
            self.env.actor,
            None,
            super::update::TriggeredBy::Orchestrator,
            command,
        )?;
        match (&triggered.started, &triggered.error) {
            (Some(started), _) => to_text(&json!({
                "started": format!("headwork {}", triggered.args.join(" ")),
                "pid": started.pid,
                "note": started.note,
                "read": "the event log (update-installed, update-failed) and `headwork doctor` (check update) say how it ended",
            })),
            (None, error) => bail!(
                "`headwork {}` did not start: {}",
                triggered.args.join(" "),
                error.as_deref().unwrap_or("no reason given")
            ),
        }
    }

    /// Refuses a park the machine's mode does not allow, or one while another runs or is starting
    /// ([`super::park_lock::running`]), before any process starts, as the dashboard's Park does.
    fn park_admissible(&self) -> Result<()> {
        if let Some(why) = headwork_core::vocabulary::park_refusal(self.store.machine_mode()?) {
            bail!("{why}");
        }
        if super::park_lock::running(self.env.home.root())? {
            bail!(
                "a park is running or starting: wait for it to finish; `board` shows the machine mode"
            );
        }
        Ok(())
    }

    fn start_detached(&self, command: &'static str, args: &Value) -> Result<String> {
        let started = super::detached::start(
            &*self.store,
            &self.env,
            &super::detached::SystemDetach,
            command,
            args,
            None,
        )?;
        let mut answer = json!({
            "started": started.started,
            "pid": started.pid,
            "log": started.log,
            "read": "`board` shows the machine mode",
        });
        if let Some(warning) = started.warning {
            answer["warning"] = json!(warning);
        }
        to_text(&answer)
    }

    fn store_report(&mut self, task: &Task) -> Option<String> {
        let warning = match super::outputs::store_done_outputs(self.store, &self.env, task) {
            Ok(stored) => stored
                .into_iter()
                .find_map(|added| added.export_error)
                .map(|error| {
                    format!(
                        "the report was stored on its item, but its file was not written: {error}"
                    )
                }),
            Err(error) => Some(format!("the report was not stored on its item: {error:#}")),
        };
        if let Some(text) = &warning {
            let logged = self.store.append_event(
                self.env.actor,
                Some(task.id),
                None,
                super::outputs::EVENT_REPORT_STORE_FAILED,
                &json!({ "warning": text }),
            );
            if let Err(error) = logged {
                return Some(format!("{text}; logging it failed too: {error}"));
            }
        }
        warning
    }

    fn item_output_add(&mut self, session: &str, role: Role, args: &Value) -> Result<String> {
        let kind: OutputKind = text(args, "kind")?.parse()?;
        let title = text(args, "title")?;
        if title.trim() == super::analysis::ANSWERS_OUTPUT_TITLE {
            bail!(
                "item_output_add: `{title}` is the grill's own output, rebuilt from the user's answers only"
            );
        }
        let optional = |key: &str| args.get(key).and_then(Value::as_str);
        let (item, task_id, created_by) = if role == Role::Orchestrator {
            (backlog_id(args)?, None, "orchestrator".to_owned())
        } else {
            let task = self.own_task(session)?;
            let named = args.get("id").and_then(Value::as_i64);
            let item = super::outputs::item_of(self.store, &task, named)
                .map_err(|error| anyhow!("item_output_add: {error:#}"))?;
            (item, Some(task.id.0), task.name.to_string())
        };
        let default_path = match (kind, optional("path"), optional("body")) {
            (OutputKind::Report, None, Some(_)) if role != Role::Orchestrator => {
                let task = self.own_task(session)?;
                super::outputs::explorer_report_path(self.store, &self.env, &task, item, &title)?
            }
            _ => None,
        };
        let added = super::outputs::add(
            self.store,
            &self.env,
            &super::outputs::OutputRequest {
                item_id: item,
                task_id,
                kind,
                title: &title,
                body: optional("body"),
                path: default_path.as_deref().or_else(|| optional("path")),
                url: optional("url"),
                meta: args.get("meta").filter(|meta| !meta.is_null()),
                created_by: &created_by,
                replaces: headwork_store::Replaces::ByKind,
            },
        )?;
        let replaced = self
            .store
            .item_outputs(item)?
            .history
            .iter()
            .find(|old| old.superseded_by == Some(added.output.id))
            .map(|old| old.id);
        to_text(&super::outputs::AddedDigest {
            output: super::outputs::OutputDigest::replaced(&added.output),
            replaced,
            exported: added.exported,
            export_error: added.export_error,
        })
    }

    fn own_task(&self, session: &str) -> Result<Task> {
        let row = self
            .store
            .hook_session(session)?
            .filter(|row| row.role == Role::Worker)
            .and_then(|row| row.task_id)
            .ok_or_else(|| anyhow!("this session has no task in headwork"))?;
        Ok(self.store.task(row)?)
    }

    /// Whether the calling session is a worker whose task is a lead.
    fn is_lead(&self) -> bool {
        match self.identity.managed() {
            Some((session, Role::Worker)) => self
                .own_task(session)
                .is_ok_and(|task| task.shape.is_lead()),
            Some(_) | None => false,
        }
    }

    /// The tasks a session's `board` and `inbox` show: for a lead or a part, the lead and its parts; `None` for the
    /// orchestrator and a plain worker, who see the whole machine.
    fn group(&self, session: &str, role: Role) -> Result<Option<Vec<TaskId>>> {
        if role != Role::Worker {
            return Ok(None);
        }
        let task = self.own_task(session)?;
        let lead = match task.shape {
            TaskShape::Lead => task.id,
            TaskShape::Part { parent } => parent,
            TaskShape::Plain => return Ok(None),
        };
        let mut ids = vec![lead];
        ids.extend(self.store.parts(lead)?);
        Ok(Some(ids))
    }

    fn scoped_board(&self, session: &str, role: Role, all: bool) -> Result<Board> {
        let mut board = self.store.board(all)?;
        if let Some(ids) = self.group(session, role)? {
            let own = self.own_task(session)?;
            board.tasks.retain(|entry| ids.contains(&entry.task.id));
            board.projects.retain(|row| &row.name == own.project());
            board.other_asks.clear();
        }
        Ok(board)
    }

    fn board(&mut self, session: &str, role: Role, args: &Value) -> Result<String> {
        let all = args.get("all").and_then(Value::as_bool).unwrap_or(false);
        super::lost::reconcile(self.store, &self.env)?;
        let board = super::board_json::board_value(
            self.env.home,
            self.env.config,
            self.store,
            self.scoped_board(session, role, all)?,
        )?;
        let board = to_text(&board)?;
        Ok(if role == Role::Orchestrator {
            format!(
                "{}{board}",
                super::digest::section(self.store, self.env.config)
            )
        } else {
            board
        })
    }

    fn status(&mut self, args: &Value) -> Result<String> {
        super::lost::reconcile(self.store, &self.env)?;
        let waiting = super::gate::waiting_tasks(self.env.home, &self.env.config.gates);
        let lines = to_text(&super::status::status_waiting(
            self.store,
            flag(args, "all"),
            &self.env.config.usage,
            &waiting,
        )?)?;
        Ok(format!(
            "{}{lines}",
            super::digest::section(self.store, self.env.config)
        ))
    }

    fn usage(&mut self, args: &Value) -> Result<String> {
        let word = |key| args.get(key).and_then(Value::as_str).map(str::to_owned);
        let options = super::usage::UsageOptions {
            by: word("by").as_deref().unwrap_or("task").parse()?,
            since: word("since"),
            task: word("task"),
            unmanaged: flag(args, "unmanaged"),
        };
        let files = super::usage::transcripts(self.env.home.claude_dir());
        let ingested = super::usage::ingest(self.store, &files, false)?;
        let mut report = super::usage::report(self.store, &options, &self.env.config.usage)?;
        report.ingest = Some(ingested);
        to_text(&report)
    }

    fn inbox(&self, session: &str, role: Role) -> Result<String> {
        let board = self.scoped_board(session, role, false)?;
        let mut items: Vec<Value> = Vec::new();
        for entry in &board.tasks {
            for ask in &entry.asks {
                items.push(json!({ "task": entry.task.name.to_string(), "ask": ask }));
            }
        }
        for ask in &board.other_asks {
            items.push(json!({ "task": null, "ask": ask }));
        }
        items.sort_by_key(|item| item["ask"]["created_at"].as_str().map(str::to_owned));
        to_text(&items)
    }

    fn spawn(&mut self, args: &Value) -> Result<String> {
        let project = ProjectName::new(text(args, "project")?)?;
        let slug = Slug::new(text(args, "slug")?)?;
        let brief = text(args, "brief")?;
        reject_removed(args, SPAWN_REMOVED)?;
        let kind = args
            .get("kind")
            .and_then(Value::as_str)
            .map_or_else(|| "task".to_owned(), str::to_owned);
        let in_main = self
            .env
            .config
            .project(&project)
            .is_some_and(|config| config.is_main_only(&kind));
        let item = backlog_arg(args)?;
        let item_commands = item
            .map(|id| self.item_commands(id, &project, &kind))
            .transpose()?;
        let carries_go = brief_carries_go(args, &brief, self.env.config)?
            || item_commands
                .as_ref()
                .is_some_and(|stored| !stored.commands.is_empty());
        let left_out_note = item
            .zip(item_commands)
            .and_then(|(id, stored)| stored.left_out_note(id, &project, &kind));
        let flags = spawn_flags(args, &kind, &project, carries_go, self.env.config)?;
        let model: Option<Model> = args
            .get("model")
            .and_then(Value::as_str)
            .map(str::parse)
            .transpose()?;
        let effort: Option<Effort> = args
            .get("effort")
            .and_then(Value::as_str)
            .map(str::parse)
            .transpose()?;
        let depends_on = match args.get("after").and_then(Value::as_str) {
            Some(name) => Some(
                self.store
                    .find_task(name)?
                    .with_context(|| format!("no task named `{name}`"))?
                    .id,
            ),
            None => None,
        };
        let allow_ask = allow_asks(args)?;
        let holds = holds_arg(args)?;
        let incoming = self.env.home.root().join("incoming");
        std::fs::create_dir_all(&incoming).context("creating the incoming briefs folder")?;
        let file = incoming.join(format!("{project}-{slug}.md"));
        std::fs::write(&file, brief).with_context(|| format!("writing {}", file.display()))?;
        let request = SpawnRequest {
            holds,
            base: None,
            request: TaskRequest {
                project,
                slug,
                kind,
                model,
                effort,
                in_main,
                keep: false,
                close: flags.close,
                review: flags.review,
                decision: None,
                merge: flags.merge,
            },
            brief: &file,
            depends_on,
            permission_mode: PermissionMode::Auto,
            allow_ask: &allow_ask,
            epic: None,
        };
        reap(self.store, &self.env)?;
        let result = super::backlog::spawn_linked(
            self.store,
            &self.env,
            self.git,
            &request,
            item,
            headwork_core::backlog::MoveVia::Spawn,
        );
        std::fs::remove_file(&file).ok();
        let spawned = result?;
        to_text(&json!({
            "task": spawned.task,
            "queue": spawned.pumped,
            "backlog_unlinked": spawned.unlinked,
            "allow_ask_left_out": left_out_note,
        }))
    }

    fn item_commands(
        &self,
        item: i64,
        project: &ProjectName,
        kind: &str,
    ) -> Result<super::backlog::ItemCommands> {
        super::backlog::item_commands(
            self.store,
            self.env.config,
            project,
            kind,
            item,
            headwork_core::backlog::MoveVia::Spawn,
        )
    }

    fn part_spawn(&mut self, lead: &Task, args: &Value) -> Result<String> {
        let project = lead.project().clone();
        if let Some(asked) = args.get("project").and_then(Value::as_str)
            && asked != project.as_str()
        {
            bail!(
                "a part runs in its lead's project `{project}`; work in `{asked}` goes to the orchestrator as a new task"
            );
        }
        let word = text(args, "slug")?;
        let prefix = format!("{}-", lead.slug());
        let slug = Slug::new(if word.starts_with(&prefix) {
            word
        } else {
            format!("{prefix}{word}")
        })?;
        let brief = text(args, "brief")?;
        let model: Option<Model> = args
            .get("model")
            .and_then(Value::as_str)
            .map(str::parse)
            .transpose()?;
        reject_removed(args, PART_SPAWN_REMOVED)?;
        let opus_reason = match model {
            Some(Model::Opus) => Some(
                text(args, "opus_reason")
                    .ok()
                    .filter(|reason| !reason.trim().is_empty())
                    .context(concat!(
                        "a part on Opus needs an `opus_reason` (new architecture, publishing or ledger code, security, ",
                        "concurrency, an audit or a plan); otherwise leave `model` out for Sonnet"
                    ))?,
            ),
            _ => None,
        };
        let depends_on = match args.get("after").and_then(Value::as_str) {
            Some(after) => Some(self.part_of(lead, after)?.id),
            None => None,
        };
        let allow_ask = allow_asks(args)?;
        let config = self.env.config;
        let carries_go = brief_carries_go(args, &brief, config)?;
        if carries_go && !lead.in_main {
            bail!(
                "a part names a user-only command, which runs in the main checkout, but you, its lead, run in a worktree: \
                 run it yourself after the user's `Allow`, or leave it out of the part's brief"
            );
        }
        let (kind, in_main, model) = part_kind(lead, carries_go, model, &self.env.config.models);
        let flags = spawn_flags(args, &kind, &project, carries_go, config)?;
        let holds = holds_arg(args)?;
        let incoming = self.env.home.root().join("incoming");
        std::fs::create_dir_all(&incoming).context("creating the incoming briefs folder")?;
        let file = incoming.join(format!("{project}-{slug}.md"));
        std::fs::write(&file, brief).with_context(|| format!("writing {}", file.display()))?;
        let request = SpawnRequest {
            holds,
            base: None,
            request: TaskRequest {
                project,
                slug,
                kind,
                model,
                effort: None,
                in_main,
                keep: false,
                close: flags.close,
                review: flags.review,
                decision: None,
                merge: flags.merge,
            },
            brief: &file,
            depends_on,
            permission_mode: PermissionMode::Auto,
            allow_ask: &allow_ask,
            epic: None,
        };
        reap(self.store, &self.env)?;
        let result = spawn_shaped(
            self.store,
            &self.env,
            &request,
            TaskShape::Part { parent: lead.id },
        );
        std::fs::remove_file(&file).ok();
        let (task, pumped) = result?;
        self.store.link_part_to_lead_items(task.id, lead.id)?;
        if let Some(reason) = opus_reason {
            self.store.append_event(
                self.env.actor,
                Some(task.id),
                None,
                "part-opus-reason",
                &json!({ "lead": lead.name.to_string(), "reason": reason }),
            )?;
        }
        let fable = task.fable_ask.map(
            |_| "Fable waits for the user's approval: the part starts once the user allows it",
        );
        to_text(&json!({ "task": task, "queue": pumped, "fable": fable }))
    }

    /// A part of `lead` by its word (`review`), its slug (`<lead slug>-review`) or its task name.
    fn part_of(&self, lead: &Task, name: &str) -> Result<Task> {
        let slug = lead.slug().as_str();
        let candidates = [
            name.to_owned(),
            format!("{}-{name}", lead.project()),
            format!("{}-{slug}-{name}", lead.project()),
        ];
        for candidate in &candidates {
            if let Some(task) = self.store.find_task(candidate)?
                && task.shape.parent() == Some(lead.id)
            {
                return Ok(task);
            }
        }
        bail!("`{name}` is not a part of {}", lead.name)
    }

    fn part_drop(&mut self, lead: &Task, args: &Value) -> Result<String> {
        let part = self.part_of(lead, &text(args, "name")?)?;
        let reason = args
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("dropped by its lead");
        self.store.drop_task(part.id, self.env.actor)?;
        self.store.append_event(
            self.env.actor,
            Some(part.id),
            None,
            "drop-reason",
            &json!({ "lead": lead.name.to_string(), "reason": reason }),
        )?;
        let report = close_dropped_part(self.store, &self.env, lead.id, part.id)?;
        pump(self.store, &self.env, self.git)?;
        to_text(&report)
    }

    fn named(&self, args: &Value) -> Result<Task> {
        let name = text(args, "name")?;
        self.store
            .find_task(&name)?
            .with_context(|| format!("no task named `{name}`"))
    }

    fn drop_task(&mut self, args: &Value) -> Result<String> {
        let task = self.named(args)?;
        let words = text(args, "user_words")?;
        let report = super::close::drop_and_close(self.store, &self.env, task.id, &words)?;
        pump(self.store, &self.env, self.git)?;
        to_text(&report.close)
    }

    fn close_task(&mut self, args: &Value) -> Result<String> {
        let task = self.named(args)?;
        let report = if args.get("force").and_then(Value::as_bool).unwrap_or(false) {
            close_forced(self.store, &self.env, self.git, task.id)?
        } else {
            close(self.store, &self.env, task.id, None)?
        };
        super::prs::refresh_dependencies(self.store, &self.env, self.git)?;
        pump(self.store, &self.env, self.git)?;
        to_text(&report)
    }

    fn answer(&mut self, args: &Value) -> Result<String> {
        let ask = match args.get("ask") {
            Some(ask) => headwork_store::AskId(ask.as_i64().context("`ask` must be an ask's id")?),
            None => super::answer::only_waiting(self.store)?,
        };
        let choice = text(args, "choice")?;
        let report = super::answer::answer(self.store, &self.env, ask, &choice)?;
        pump(self.store, &self.env, self.git)?;
        to_text(&report)
    }

    fn queue(&mut self, args: &Value) -> Result<String> {
        let names: Vec<String> = args
            .get("order")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if !names.is_empty() {
            let ids = names
                .iter()
                .map(|name| {
                    self.store
                        .find_task(name)?
                        .map(|task| task.id)
                        .with_context(|| format!("no task named `{name}`"))
                })
                .collect::<Result<Vec<_>>>()?;
            self.store.set_queue_order(&ids, self.env.actor)?;
        }
        reap(self.store, &self.env)?;
        super::prs::refresh_dependencies(self.store, &self.env, self.git)?;
        to_text(&pump(self.store, &self.env, self.git)?)
    }

    fn rule_add(&mut self, args: &Value) -> Result<String> {
        let scope = text(args, "scope")?;
        let scope = scope
            .parse::<Role>()
            .map_or(scope, |role| role.as_str().to_owned());
        let body = text(args, "text")?;
        let known = matches!(scope.as_str(), "global" | "orchestrator" | "worker")
            || self
                .env
                .config
                .projects
                .keys()
                .any(|project| project.as_str() == scope);
        if !known {
            bail!(
                "unknown scope `{scope}`: use global, orchestrator, worker or a configured project"
            );
        }
        if body.trim().is_empty() {
            bail!("a rule needs text");
        }
        let id = self.store.add_rule(&scope, &body, self.env.actor)?;
        let version = self.bump_rules()?;
        to_text(&json!({ "id": id, "scope": scope, "rules_version": version }))
    }

    fn rule_retire(&mut self, args: &Value) -> Result<String> {
        let id = args
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| anyhow!("`id` must be an integer"))?;
        self.store.retire_rule(id, self.env.actor)?;
        let version = self.bump_rules()?;
        to_text(&json!({ "retired": id, "rules_version": version }))
    }

    fn bump_rules(&mut self) -> Result<i64> {
        let files = rules::current(self.store, self.env.home, self.env.config, self.env.host)?;
        Ok(self.store.observe_rules(files.hash(), self.env.actor)?)
    }

    fn report(&mut self, session: &str, task: &Task, args: &Value) -> Result<String> {
        let status = text(args, "status")?;
        if !STATUSES.contains(&status.as_str()) {
            bail!("`status` must be one of {}", STATUSES.join(", "));
        }
        let summary = text(args, "summary")?;
        let links: Vec<String> = args
            .get("links")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let pr = args
            .get("pr")
            .and_then(Value::as_str)
            .map(parse_pr)
            .transpose()?;
        if status == "review" && pr.is_none() {
            bail!("a `review` report needs `pr`, the pull request's URL");
        }
        self.store
            .record_report(task.id, session, &status, &summary, &links, pr.as_ref())?;
        let mut moved = None;
        if status == "review"
            && task.state != TaskState::InReview
            && let Some(pr) = &pr
        {
            let repo_allowed = self
                .env
                .config
                .project(task.project())
                .is_some_and(|project| {
                    project
                        .allowed_repos
                        .iter()
                        .any(|repo| repo.as_str().eq_ignore_ascii_case(&pr.repo))
                });
            match self.store.transition(
                task.id,
                &Trigger::ReviewOpened { repo_allowed },
                self.env.actor,
            ) {
                Ok(step) => moved = Some(step.to),
                Err(StoreError::Refused { refusal, .. }) => {
                    return to_text(
                        &json!({ "recorded": true, "state": task.state, "note": refusal.to_string() }),
                    );
                }
                Err(error) => return Err(error.into()),
            }
        }
        let state = moved.unwrap_or(self.store.task(task.id)?.state);
        let note = if status == "review" {
            let fresh = self.store.task(task.id)?;
            let outcome = super::flags::start_planned(
                self.store,
                self.env.config,
                self.env.home.root(),
                &fresh,
                headwork_core::PlanMoment::FirstPullRequest,
                self.env.actor,
            )?;
            match self.auto_start(&fresh, &outcome) {
                Some(Ok(started)) => Some(format!(
                    "headwork: the planned review started as the part `{}` on the committed HEAD. Keep working (CI fixes are \
                     fine) and wait for its findings. {}",
                    started.part, started.next
                )),
                Some(Err(error)) => outcome
                    .note()
                    .map(|note| format!("{note} (automatic start failed: {error:#})")),
                None => outcome.note(),
            }
        } else {
            None
        };
        let mut reply = json!({ "recorded": true, "status": status, "state": state });
        if let Some(note) = note {
            reply["note"] = Value::String(note);
        }
        to_text(&reply)
    }

    fn auto_start(
        &mut self,
        lead: &Task,
        outcome: &super::flags::PlannedOutcome,
    ) -> Option<Result<super::review::Started>> {
        matches!(outcome, super::flags::PlannedOutcome::Requested { .. }).then(|| {
            super::review::start_in(self.store, &self.env, lead, super::review::StartMode::Auto)
        })
    }

    fn done(&mut self, session: &str, task: Task, args: &Value) -> Result<String> {
        if task.keep {
            bail!("a keep task does not finish by itself: the orchestrator or the user closes it");
        }
        if self.store.open_ask_of(session)?.is_some() {
            bail!("a question to the user is still open: wait for the answer before `done`");
        }
        if let Some(job) = self
            .store
            .open_jobs(Some(task.id))?
            .into_iter()
            .find(|job| job.state == headwork_core::JobState::Running)
        {
            bail!(
                "job `{}` of this task still runs: stop it with `job_stop` or wait for it before `done`",
                job.label
            );
        }
        if matches!(
            task.state,
            TaskState::Closing | TaskState::Closed | TaskState::Dropped
        ) {
            bail!("the task is already {}", task.state);
        }
        let unsure = match super::done_check::run(&self.env, &task, args) {
            Ok(super::done_check::Outcome::Pass) => None,
            Ok(super::done_check::Outcome::Unsure(why)) => {
                self.store.append_event(
                    self.env.actor,
                    Some(task.id),
                    Some(session),
                    "done-check-unsure",
                    &json!({ "why": why }),
                )?;
                Some(why)
            }
            Err(refusal) => {
                self.store.append_event(
                    self.env.actor,
                    Some(task.id),
                    Some(session),
                    "done-check-refused",
                    &json!({ "why": refusal.to_string() }),
                )?;
                return Err(refusal);
            }
        };
        let outcome = if task.state == TaskState::Merged {
            super::flags::PlannedOutcome::None
        } else {
            super::flags::start_planned(
                self.store,
                self.env.config,
                self.env.home.root(),
                &task,
                headwork_core::PlanMoment::Done,
                self.env.actor,
            )?
        };
        let started = self.auto_start(&task, &outcome);
        match outcome {
            super::flags::PlannedOutcome::Requested { review, level, .. } => match started {
                Some(Ok(started)) => bail!(
                    "review-planned: a level-{level} review (review {review}) was planned for this task and started as the \
                     part `{}` on the committed HEAD; `done` waits for it. {}",
                    started.part,
                    started.next
                ),
                Some(Err(error)) => bail!(
                    "review-planned: a level-{level} review (review {review}) was planned for this task; commit your work, \
                     then call `review_start` (automatic start failed: {error:#})"
                ),
                None => bail!(
                    "review-planned: a level-{level} review (review {review}) was planned for this task; commit your work, \
                     then call `review_start`"
                ),
            },
            super::flags::PlannedOutcome::FlowBroken(_)
            | super::flags::PlannedOutcome::None
            | super::flags::PlannedOutcome::AlreadyOpen => {}
        }
        let said = args.get("summary").and_then(Value::as_str);
        let summary = said.unwrap_or("done").to_owned();
        let outcome = outcome_of(args)?;
        let report_warning = self.store_report(&task);
        begin_own_close(self.store, &self.env, self.git, task.id)?;
        self.store
            .record_report(task.id, session, "done", &summary, &[], None)?;
        let partial = self.record_outcome(&task, session, outcome, said)?;
        self.closing = Some(task);
        Ok(done_reply(partial, unsure, report_warning))
    }
}

fn done_reply(
    partial: Option<String>,
    unsure: Option<String>,
    report_warning: Option<String>,
) -> String {
    let head = "done recorded; this session, its pane and its worktree close now";
    let text = partial.unwrap_or_else(|| {
        unsure.map_or_else(
            || head.to_owned(),
            |why| format!("{head}. The done check could not tell ({why}): it did not block"),
        )
    });
    match report_warning {
        Some(warning) => format!("{text}. Warning: {warning}"),
        None => text,
    }
}

fn items<T: serde::de::DeserializeOwned>(args: &Value) -> Result<Vec<T>> {
    let items = args.get("items").cloned().unwrap_or_else(|| json!([]));
    serde_json::from_value(items)
        .map_err(|error| anyhow!("`items` does not have the expected shape: {error}"))
}

/// The kind, main-checkout flag and model of a part: a part of an exploration explores too, on Sonnet unless told otherwise.
/// A part never takes the `review` kind from its lead: only the review start creates review parts, which skip the queue.
fn part_kind(
    lead: &Task,
    carries_go: bool,
    model: Option<Model>,
    models: &headwork_core::config::ModelsConfig,
) -> (String, bool, Option<Model>) {
    let inherits = carries_go || lead.kind == headwork_core::EXPLORE_KIND;
    let kind = if inherits && lead.kind != headwork_core::REVIEW_KIND {
        lead.kind.clone()
    } else {
        "task".to_owned()
    };
    (
        kind,
        carries_go,
        model.or_else(|| models.for_part(&lead.kind)),
    )
}

fn outcome_of(args: &Value) -> Result<TaskOutcome> {
    Ok(args
        .get("outcome")
        .and_then(Value::as_str)
        .map(str::parse)
        .transpose()?
        .unwrap_or_default())
}

fn backlog_id(args: &Value) -> Result<i64> {
    args.get("id")
        .and_then(Value::as_i64)
        .ok_or_else(|| anyhow!("`id` is required and must be an integer"))
}

fn text(args: &Value, key: &str) -> Result<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("`{key}` is required and must be a string"))
}

fn brief_carries_go(args: &Value, brief: &str, config: &headwork_core::Config) -> Result<bool> {
    Ok(!allow_asks(args)?.is_empty()
        || !user_go::named_user_only(brief, &config.all_user_only()).is_empty())
}

fn spawn_flags(
    args: &Value,
    kind: &str,
    project: &ProjectName,
    carries_go: bool,
    config: &headwork_core::Config,
) -> Result<super::flags::SpawnFlags> {
    let merge: Option<MergeMode> = args
        .get("merge")
        .and_then(Value::as_str)
        .map(str::parse)
        .transpose()?;
    let close = optional_bool(args, "ask_close")?.then_some(CloseMode::Confirm);
    let review = match args.get("review") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .and_then(|number| u8::try_from(number).ok())
                .ok_or_else(|| anyhow!("`review` must be 0, 1, 2 or 3"))?,
        ),
    };
    super::flags::resolve(
        kind,
        close,
        review,
        merge,
        super::flags::merge_facts(config, project, kind, carries_go),
    )
}

/// A list of strings under `key`; empty when absent.
fn strings(args: &Value, key: &str) -> Result<Vec<String>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| anyhow!("`{key}` holds strings"))
            })
            .collect(),
        Some(_) => bail!("`{key}` is a list of strings"),
    }
}

/// The plan fields of a tool call: `brief`, `kind`, `model`, `review`, `merge`, `close` and `effort`.
fn plan_fields(args: &Value) -> Result<super::epic::PlanFields> {
    let optional = |key| args.get(key).and_then(Value::as_str).map(str::to_owned);
    Ok(super::epic::PlanFields {
        brief: optional("brief"),
        kind: optional("kind"),
        model: optional("model"),
        review: match args.get("review") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .ok_or_else(|| anyhow!("`review` must be 0, 1, 2 or 3"))?,
            ),
        },
        migration: migration_arg(args)?,
        scene: scene_arg(args)?,
    })
}

/// The optional boolean `migration` of a tool call.
fn migration_arg(args: &Value) -> Result<Option<bool>> {
    match args.get("migration") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_bool()
            .map(Some)
            .ok_or_else(|| anyhow!("`migration` must be true or false")),
    }
}

/// The optional backlog item id `backlog` of a spawn call.
fn backlog_arg(args: &Value) -> Result<Option<i64>> {
    args.get("backlog")
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .as_i64()
                .ok_or_else(|| anyhow!("`backlog` is a backlog item's id, an integer"))
        })
        .transpose()
}

/// The start holds a spawn call plans: its `migration` and `scene`.
fn holds_arg(args: &Value) -> Result<TaskHolds> {
    Ok(TaskHolds::new(
        migration_arg(args)?.unwrap_or(false),
        scene_arg(args)?.as_deref(),
    ))
}

/// The optional string `scene` of a tool call, under the one scene rule ([`headwork_core::backlog::check_scene`]); a blank
/// string passes through as an empty id, which `plan_edit` reads as "clear".
fn scene_arg(args: &Value) -> Result<Option<String>> {
    match args.get("scene") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(scene)) => {
            Ok(Some(headwork_core::backlog::check_scene(scene)?.to_owned()))
        }
        Some(_) => bail!("`scene` must be a string"),
    }
}

/// A list of item ids under `key`; empty when absent.
fn ids(args: &Value, key: &str) -> Result<Vec<i64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(ids)) => ids
            .iter()
            .map(|id| {
                id.as_i64()
                    .ok_or_else(|| anyhow!("`{key}` holds item ids as integers"))
            })
            .collect(),
        Some(_) => bail!("`{key}` is a list of item ids"),
    }
}

fn optional_integer(args: &Value, key: &str) -> Result<Option<i64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| anyhow!("`{key}` must be an integer")),
    }
}

fn optional_bool(args: &Value, key: &str) -> Result<bool> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| anyhow!("`{key}` must be a boolean")),
    }
}

fn flag(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

const SPAWN_REMOVED: &[(&str, &str)] = &[
    (
        "decided_by",
        "removed: nobody records who chose the flags; leave it out",
    ),
    (
        "reason",
        "removed: nobody records why the flags were chosen; leave it out",
    ),
    (
        "flag_reason",
        "removed: nobody records why the flags were chosen; leave it out",
    ),
    (
        "keep",
        "removed: a task closes when it is done; use `ask_close` to be asked first",
    ),
    (
        "in_main",
        "removed: a kind that is main-only for the project runs in its main checkout; pass that `kind`",
    ),
    ("mode", "removed: workers always run in auto mode"),
    ("depends_on", "renamed: use `after`"),
    (
        "close",
        "replaced: pass `ask_close: true` to be asked before closing; kind `silent` closes silently",
    ),
];

const PART_SPAWN_REMOVED: &[(&str, &str)] = &[
    (
        "decided_by",
        "removed: nobody records who chose the flags; leave it out",
    ),
    (
        "flag_reason",
        "removed: nobody records why the flags were chosen; leave it out",
    ),
    (
        "reason",
        "renamed: use `opus_reason` (only a part on Opus needs one)",
    ),
    (
        "close",
        "replaced: pass `ask_close: true` to be asked before closing",
    ),
];

/// Refuses an argument a tool no longer takes, naming what replaces it.
fn reject_removed(args: &Value, removed: &[(&str, &str)]) -> Result<()> {
    for (key, why) in removed {
        if args.get(*key).is_some_and(|value| !value.is_null()) {
            bail!("`{key}` is {why}");
        }
    }
    Ok(())
}

/// The `allow_ask` commands of a spawn or a part spawn: a list of strings, one string, or none.
fn allow_asks(args: &Value) -> Result<Vec<String>> {
    match args.get("allow_ask") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .context("`allow_ask` holds commands as strings")
            })
            .collect(),
        Some(Value::String(command)) => Ok(vec![command.clone()]),
        Some(_) => bail!("`allow_ask` is a list of commands"),
    }
}

fn to_text(value: &impl serde::Serialize) -> Result<String> {
    Ok(serde_json::to_string_pretty(value)?)
}

/// `owner/name` and the number of a GitHub pull request URL.
const PR_URL_SHAPE: &str = "`pr` must be a https://<host>/<owner>/<repo>/pull/<n> URL, on github.com or a GitHub Enterprise host";

/// The pull request at `url`, `https://<host>/<owner>/<repo>/pull/<n>` on any host: github.com or a GitHub
/// Enterprise one such as `ghe.example.com`. The URL is kept whole, host included; `repo` is `<owner>/<repo>`.
fn parse_pr(url: &str) -> Result<NewPr> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| anyhow!(PR_URL_SHAPE))?;
    let mut parts = rest.trim_end_matches('/').split('/');
    let (Some(host), Some(owner), Some(name), Some("pull"), Some(number), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        bail!(PR_URL_SHAPE);
    };
    if [host, owner, name].iter().any(|part| part.is_empty()) {
        bail!(PR_URL_SHAPE);
    }
    Ok(NewPr {
        repo: format!("{owner}/{name}"),
        number: number
            .parse()
            .map_err(|_| anyhow!("`pr` has no pull request number"))?,
        url: url.to_owned(),
    })
}

fn success(id: &Value, result: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn failure(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn registration(args: &Value) -> Result<Registration> {
    let command_line = args
        .get("argv")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .ok_or_else(|| anyhow!("`argv` is required and must be an array of strings"))?;
    Ok(Registration {
        label: text(args, "label")?,
        argv: command_line,
        cwd: args.get("cwd").and_then(Value::as_str).map(str::to_owned),
        pid: args
            .get("pid")
            .and_then(Value::as_u64)
            .map(u32::try_from)
            .transpose()
            .context("`pid` does not fit a process id")?,
        park_policy: args
            .get("park_policy")
            .and_then(Value::as_str)
            .map(str::parse)
            .transpose()?,
        checkpoint_path: args
            .get("checkpoint_path")
            .and_then(Value::as_str)
            .map(str::to_owned),
        restart: args.get("restart").and_then(Value::as_bool),
        gate: args
            .get("gate")
            .and_then(Value::as_str)
            .map(str::parse)
            .transpose()?,
    })
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]

    use super::{
        BacklogOwner, Effort, GateClass, MergeMode, Model, ParkPolicy, SANDBOX_HOST_TOOLS,
        SANDBOX_REFUSED_TOOLS, TOOLS, TaskOutcome, Value, Words, parse_pr,
    };

    fn enum_sets(value: &Value, found: &mut Vec<(String, Vec<String>)>) {
        if let Value::Object(map) = value {
            for (key, inner) in map {
                if let Some(words) = inner.get("enum").and_then(Value::as_array) {
                    let words = words
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect();
                    found.push((key.clone(), words));
                }
                enum_sets(inner, found);
            }
        }
    }

    #[test]
    fn tool_enums_match_the_words_of_their_types() {
        let expected: [(&str, &[&str]); 6] = [
            ("model", Model::WORDS),
            ("effort", Effort::WORDS),
            ("merge", MergeMode::WORDS),
            ("gate", GateClass::WORDS),
            ("outcome", TaskOutcome::WORDS),
            ("park_policy", ParkPolicy::WORDS),
        ];
        let mut checked = 0;
        for tool in TOOLS {
            let mut found = Vec::new();
            enum_sets(&(tool.schema)(), &mut found);
            for (key, words) in found {
                let owner_ok = key != "owner" || words == BacklogOwner::WORDS;
                assert!(owner_ok, "{}: owner enum drifted", tool.name);
                if let Some((_, want)) = expected.iter().find(|(name, _)| *name == key) {
                    assert_eq!(
                        &words, want,
                        "{}: `{key}` enum drifted from its type",
                        tool.name
                    );
                    checked += 1;
                }
            }
        }
        assert!(
            checked >= 6,
            "the schemas name at least one enum per type, saw {checked}"
        );
    }

    #[test]
    fn every_tool_is_classified_for_a_sandbox_home_as_store_host_or_refused() {
        const STORE: &[&str] = &[
            "board",
            "status",
            "usage",
            "inbox",
            "item_show",
            "item_output_add",
            "item_output_show",
            "item_output_list",
            "item_read",
            "item_unread",
            "backlog_list",
            "backlog_add",
            "backlog_depend",
            "backlog_relate",
            "backlog_undepend",
            "backlog_done",
            "backlog_later",
            "backlog_cancel",
            "backlog_block",
            "backlog_reopen",
            "backlog_edit",
            "item_block",
            "plan_list",
            "plan_add",
            "plan_edit",
            "plan_depend",
            "plan_undepend",
            "plan_cancel",
            "plan_finish",
            "analysis_brief",
            "analysis_split",
            "analysis_finish",
            "rules",
            "rule_add",
            "rule_retire",
            "report",
            "done",
            "recap",
            "job_status",
        ];
        let classes = [
            ("store", STORE),
            ("host", SANDBOX_HOST_TOOLS),
            ("refused", SANDBOX_REFUSED_TOOLS),
        ];
        for tool in TOOLS {
            let found: Vec<&str> = classes
                .iter()
                .filter(|(_, names)| names.contains(&tool.name))
                .map(|(class, _)| *class)
                .collect();
            assert_eq!(
                found.len(),
                1,
                "`{}` must be in exactly one sandbox class, saw {found:?}: add a new tool to `STORE` here or to a `SANDBOX_*_TOOLS` list",
                tool.name
            );
        }
        for (class, names) in classes {
            for name in names {
                assert!(
                    TOOLS.iter().any(|tool| tool.name == *name),
                    "{class} names `{name}`, which is no tool"
                );
            }
        }
    }

    #[test]
    fn a_pull_request_url_parses_on_any_host() {
        let cases = [
            (
                "https://github.com/Ivan091/demo/pull/12",
                "Ivan091/demo",
                12,
            ),
            (
                "https://ghe.example.com/team/config/pull/3",
                "team/config",
                3,
            ),
            (
                "https://ghe.example.com/team/config/pull/3/",
                "team/config",
                3,
            ),
        ];
        for (url, repo, number) in cases {
            let pr = parse_pr(url).unwrap();
            assert_eq!((pr.repo.as_str(), pr.number), (repo, number), "{url}");
            assert_eq!(pr.url, url, "the URL is kept whole, host included");
        }
    }

    #[test]
    fn anything_else_is_refused() {
        for url in [
            "http://github.com/o/r/pull/1",
            "github.com/o/r/pull/1",
            "https://github.com/o/r/issues/1",
            "https://github.com/o/r/pull/1/files",
            "https://github.com/o/pull/1",
            "https:///o/r/pull/1",
            "https://ghe.example.com//r/pull/1",
            "https://ghe.example.com/o/r/pull/x",
        ] {
            assert!(parse_pr(url).is_err(), "{url}");
        }
    }
}
