//! `headwork hook <event>`: what each Claude Code hook decides (design section 3.2).
//!
//! A hook reads the event's JSON from stdin and its session's identity from `HEADWORK_SESSION`; a session without it,
//! or unknown to the store, is unmanaged and always allowed. Every deny is logged with its rule id. A rule in shadow mode
//! (`RuleId::mode`) lets the call go ahead; an enforced one, the hook exits 2 with the reason on stderr, the
//! form that blocks in every permission mode. An enforced `Stop` deny exits 0 and hands the reason back as
//! `additionalContext` when the running Claude Code is [`STOP_CONTEXT_SINCE`] or newer.

use headwork_adapters::spawn::Logged;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use headwork_adapters::git::{Gh, GitHost};
use headwork_adapters::gitfiles;
use headwork_adapters::host::{Choice, SurfaceId, TerminalHost};
use headwork_core::MergeMode;
use headwork_core::config::{
    Delivery, EXPLORE_KIND, PUSH_SETTLE_MS_MAX, ProjectConfig, PushMode, REVIEW_KIND,
    WorktreeCommand,
};
use headwork_core::guard::ask::is_review_header;
use headwork_core::guard::ask::{AskFacts, Precondition, Question, check_ask};
use headwork_core::guard::grants::brief_grants;
use headwork_core::guard::stop::{StopFacts, check_stop, closes_on_stop, stops_unfinished};
use headwork_core::guard::{
    ALLOW_HEADER, CLOSE_HEADER, DEFAULT_BRANCHES, Decision, GuardPath, MergeAsk, Places, Reserved,
    Rewrite, Scope, ToolCall, Verdict, check_tool, quoted_line, repo_from_url,
};
use headwork_core::lifecycle::{SessionFacts, Trigger};
use headwork_core::names::kept_text;
use headwork_core::numbers::reads_ticket_tables;
use headwork_core::pr_comments::{DeliveredVia, takes_comments};
use headwork_core::quiet::{StuckCause, StuckFacts};
use headwork_core::review::{ParsedCommand, parse_command};
use headwork_core::wait::{WaitTarget, WaitedOn, first_unwatched};
use headwork_core::{
    Actor, AskKind, Config, PermissionMode, PullState, ReviewState, Role, RuleId, SessionState,
    TaskState,
};
use headwork_store::EVENT_TICKET_DB_READ;
use headwork_store::{
    EVENT_DENY, EVENT_PROMPT, EVENT_STOP, EVENT_TOOL, EVENT_TOOL_PRE, EVENT_WOULD_DENY,
    HookSession, Injection, NewAsk, ReviewError, RulesSent, Store, StoreError, Task,
};
use serde_json::{Value, json};

use super::identity::Identity;
use super::lost::{self, LostCause};
use super::mcp::ToolView;
use super::proposals::{is_proposals_ask, waiting_question};
use super::rules::{self, Card, Delivered};
use super::{Env, slashed};
use crate::home::Home;
use headwork_core::proposals::{is_ask_options, is_proposals_header, is_same_question};

pub use headwork_core::hook_event::HookEvent;

/// The event of a heavy Bash line the hook wrapped in the cpu gate, with its `old` and `new` command.
pub const EVENT_HEAVY_REWRITTEN: &str = "heavy-rewritten";

/// Tools whose calls `PostToolUse` records for the ask and stop checks.
pub const TRACKED_TOOLS: &[&str] = &[
    "AskUserQuestion",
    "PushNotification",
    "SendUserFile",
    "SendMessage",
];

/// What a hook answers Claude.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HookReply {
    /// JSON for stdout, such as `additionalContext`.
    pub stdout: Option<String>,
    /// The reason of a blocking deny, for stderr.
    pub stderr: Option<String>,
    /// 0, or 2 for a blocking deny.
    pub exit: u8,
    /// Whether the reply refuses the call or keeps the turn going, whichever form it takes.
    pub refused: bool,
}

impl HookReply {
    fn context(event: HookEvent, text: &str) -> Self {
        let body = json!({
            "hookSpecificOutput": { "hookEventName": event.claude_name(), "additionalContext": text }
        });
        Self {
            stdout: Some(body.to_string()),
            ..Self::default()
        }
    }
}

/// The first Claude Code that continues the turn on a `Stop` hook's `additionalContext`; an older one ignores it.
pub const STOP_CONTEXT_SINCE: (u32, u32, u32) = (2, 1, 163);

/// Facts a hook reads from git.
pub trait GitProbe: std::fmt::Debug {
    /// The branch checked out in `dir`.
    fn branch(&self, dir: &str) -> Option<String>;
    /// The branch a rebase stopped in `dir` returns to.
    fn rebasing(&self, dir: &str) -> Option<String> {
        gitfiles::rebasing(Path::new(dir))
    }
    /// The remotes of `dir`: name and `owner/name`.
    fn remotes(&self, dir: &str) -> Vec<(String, String)>;
    /// Whether the pull request at `url` is merged now, as the git host says.
    ///
    /// # Errors
    ///
    /// Returns why the pull request could not be read.
    fn pr_merged(&self, url: &str) -> Result<bool, String>;
}

/// The real git.
#[derive(Debug, Clone, Copy, Default)]
pub struct Git;

impl Git {
    fn run(dir: &str, args: &[&str]) -> Option<String> {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output_logged()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }
}

impl GitProbe for Git {
    fn branch(&self, dir: &str) -> Option<String> {
        if let Some(branch) = gitfiles::dirs(Path::new(dir)).and_then(|dirs| dirs.abbrev_head()) {
            return Some(branch);
        }
        Self::run(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).filter(|branch| !branch.is_empty())
    }

    fn remotes(&self, dir: &str) -> Vec<(String, String)> {
        if let Some(Ok(remotes)) = gitfiles::dirs(Path::new(dir)).map(|dirs| dirs.remotes()) {
            return remotes
                .into_iter()
                .filter_map(|(name, url)| Some((name, repo_from_url(&url)?)))
                .collect();
        }
        Self::run(dir, &["remote", "-v"])
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                let name = words.next()?;
                let repo = repo_from_url(words.next()?)?;
                Some((name.to_owned(), repo))
            })
            .collect()
    }

    fn pr_merged(&self, url: &str) -> Result<bool, String> {
        Gh::default()
            .pr_by_url(url)
            .map(|pr| pr.is_some_and(|pr| pr.state == PullState::Merged))
            .map_err(|error| error.to_string())
    }
}

/// Everything a hook acts with besides the store.
#[derive(Debug, Clone, Copy)]
pub struct HookEnv<'a> {
    /// The home folder.
    pub home: &'a Home,
    /// The machine config.
    pub config: &'a Config,
    /// The terminal host, for blocked states.
    pub host: &'a dyn TerminalHost,
    /// Git facts.
    pub git: &'a dyn GitProbe,
    /// The git host, for the checked close a stop makes of a task that reported `done`.
    pub prs: &'a dyn GitHost,
    /// The `headwork` program, named in the rules.
    pub exe: &'a Path,
    /// The temp folder, where Claude's scratchpad lives.
    pub temp: &'a Path,
    /// The processes and the queue, for the slot of a session that waits on the user.
    pub slots: &'a dyn super::waiting::SlotProbe,
}

impl HookEnv<'_> {
    /// The command environment a hook acts with.
    #[must_use]
    pub const fn ops_env(&self) -> Env<'_> {
        Env {
            home: self.home,
            config: self.config,
            host: self.host,
            exe: self.exe,
            actor: Actor::Hook,
        }
    }
}

/// Runs one hook for a managed session.
///
/// # Errors
///
/// Fails when the store fails; the caller reports it without blocking.
pub fn run_hook(
    store: &mut Store,
    env: &HookEnv<'_>,
    event: HookEvent,
    session_id: &str,
    input: &Value,
) -> Result<HookReply> {
    run_hook_within(
        store,
        env,
        event,
        session_id,
        input,
        &AtomicBool::new(false),
    )
}

/// Runs one hook as [`run_hook`] under a deadline: `allowed` is set once the answer is known to be yes and only its side
/// effects are left ([`super::hook_journal::Call::allowed`]).
///
/// # Errors
///
/// Fails when the store fails; the caller reports it without blocking.
pub fn run_hook_within(
    store: &mut Store,
    env: &HookEnv<'_>,
    event: HookEvent,
    session_id: &str,
    input: &Value,
    allowed: &AtomicBool,
) -> Result<HookReply> {
    let Some(mut session) = store.hook_session(session_id)? else {
        return Ok(HookReply::default());
    };
    let claude_id = input.get("session_id").and_then(Value::as_str);
    if matches!(event, HookEvent::SessionRules | HookEvent::SessionContext) {
        return reading_hook(store, env, &session, event, claude_id, input);
    }
    adopt_conversation(store, &mut session, event, claude_id, input)?;
    if !session.owns(claude_id) {
        return nested(store, env, &session, event, claude_id, input, allowed);
    }
    store.touch_session(&session.id)?;
    store.set_session_waiting(&session.id, false, Actor::Hook)?;
    store.set_session_idle(&session.id, false, Actor::Hook)?;
    if let Some(mode) = input
        .get("permission_mode")
        .and_then(Value::as_str)
        .and_then(|word| word.parse::<PermissionMode>().ok())
    {
        store.set_session_mode(&session.id, mode, Actor::Hook)?;
    }
    if matches!(event, HookEvent::Stop | HookEvent::SessionEnd) {
        read_usage(store, env, &session, input);
        super::tick_wake::nudge(env.home.root());
    }
    if event != HookEvent::SessionEnd {
        heal(store, &mut session)?;
    }
    let task = session.task_id.map(|id| store.task(id)).transpose()?;
    let call = Call {
        env,
        session: &session,
        task: task.as_ref(),
        input,
        allowed,
    };
    let changes_state = changes_shown_state(event, &call);
    let reply = match event {
        HookEvent::SessionStart => session_start(store, &call),
        HookEvent::SessionRules | HookEvent::SessionContext => Ok(HookReply::default()),
        HookEvent::UserPromptSubmit => prompt(store, &call),
        HookEvent::PreToolUse => {
            drop(end_stall(store, &call));
            pre_tool(store, &call)
        }
        HookEvent::PostToolUse => post_tool(store, &call),
        HookEvent::Stop => {
            let reply = stop(store, &call)?;
            if !reply.refused {
                store.append_event(
                    Actor::Hook,
                    session.task_id,
                    Some(&session.id),
                    EVENT_STOP,
                    &json!({}),
                )?;
            }
            Ok(reply)
        }
        HookEvent::SessionEnd => session_end(store, &call),
    }?;
    if changes_state {
        super::sidebar::send(store, env.config, env.host, env.home.root(), &session.id);
    }
    Ok(reply)
}

/// Whether a hook event can change what the sidebar shows for its session.
fn changes_shown_state(event: HookEvent, call: &Call<'_>) -> bool {
    match event {
        HookEvent::UserPromptSubmit | HookEvent::Stop | HookEvent::SessionEnd => true,
        HookEvent::PreToolUse | HookEvent::PostToolUse => {
            call.text("tool_name") == Some("AskUserQuestion")
        }
        HookEvent::SessionStart | HookEvent::SessionRules | HookEvent::SessionContext => false,
    }
}

/// Logs the first tool call after a stall was put on record, so the tick sees that the session moved: most tools leave no
/// event (`docs/quiet-workers.md`). A push logs its own. The caller
/// ignores a failure: it costs at most one push too many, and must never keep the call from its guards.
fn end_stall(store: &Store, call: &Call<'_>) -> Result<()> {
    let tool = call.text("tool_name").unwrap_or_default();
    if tool == "PushNotification" || !store.stall_unmoved(&call.session.id)? {
        return Ok(());
    }
    store.append_event(
        Actor::Hook,
        call.session.task_id,
        Some(&call.session.id),
        EVENT_TOOL_PRE,
        &json!({ "tool": tool }),
    )?;
    Ok(())
}

/// The event a hook of a nested `claude` logs: one that a session's tool started, whose `session_id` is neither the
/// session's nor its current conversation.
pub const EVENT_NESTED_SESSION: &str = "nested-session";

/// The event that consumes a conversation switch: a later `SessionStart` needs a new `session-end` to be adopted.
pub const EVENT_CONVERSATION_ADOPTED: &str = "conversation-adopted";

/// Adopts the conversation a `/clear` or `/resume` switched to: a `SessionStart` with source `clear` or `resume` right
/// after a `session-end` with a switch reason, carrying an id the session does not own yet.
fn adopt_conversation(
    store: &Store,
    session: &mut HookSession,
    event: HookEvent,
    claude_id: Option<&str>,
    input: &Value,
) -> Result<()> {
    let Some(id) = claude_id else {
        return Ok(());
    };
    if event != HookEvent::SessionStart || session.owns(Some(id)) {
        return Ok(());
    }
    if switch_pending(store, session, input)? {
        store.set_session_conversation(&session.id, id)?;
        store.append_event(
            Actor::Hook,
            session.task_id,
            Some(&session.id),
            EVENT_CONVERSATION_ADOPTED,
            &json!({ "conversation": id }),
        )?;
        session.conversation_id = Some(id.to_owned());
    }
    Ok(())
}

/// Whether this start follows a `session-end` of a switch reason that no conversation was adopted for yet.
fn switch_pending(store: &Store, session: &HookSession, input: &Value) -> Result<bool> {
    let switched_to = input
        .get("source")
        .and_then(Value::as_str)
        .is_some_and(|source| CONVERSATION_SWITCH.contains(&source));
    Ok(switched_to
        && store
            .last_session_end_reason(&session.id)?
            .is_some_and(|reason| CONVERSATION_SWITCH.contains(&reason.as_str())))
}

/// The `session-rules` and `session-context` hooks: they write no session or task state. They run beside `session-start`,
/// so after a `/clear` or `/resume` they may see the new conversation before, during or after it is adopted: an id the
/// session does not own counts while the switch is pending, and else once a second read shows it adopted. A nested
/// `claude` gets nothing.
fn reading_hook(
    store: &Store,
    env: &HookEnv<'_>,
    session: &HookSession,
    event: HookEvent,
    claude_id: Option<&str>,
    input: &Value,
) -> Result<HookReply> {
    if !session.owns(claude_id)
        && !switch_pending(store, session, input)?
        && !store
            .hook_session(&session.id)?
            .is_some_and(|fresh| fresh.owns(claude_id))
    {
        return Ok(HookReply::default());
    }
    let task = session.task_id.map(|id| store.task(id)).transpose()?;
    let call = Call {
        env,
        session,
        task: task.as_ref(),
        input,
        allowed: &AtomicBool::new(false),
    };
    let text = if event == HookEvent::SessionRules {
        let files = rules::RuleFiles::load(env.home, env.config)?;
        match rules::delivery(render_rules(store, &call, &files)?, &lost_part_note(&call)) {
            Delivered::Parts(_, second) => second,
            Delivered::Whole(_) | Delivered::TooLong(_) => String::new(),
        }
    } else {
        format!("{}{}", item_line(store, &call), mcp_section(store, &call))
            .trim()
            .to_owned()
    };
    Ok(if text.is_empty() {
        HookReply::default()
    } else {
        HookReply::context(event, &text)
    })
}

/// A hook of a nested `claude`: its guards and its pushes and pull requests count as the task's, nothing else does. The
/// other events only log [`EVENT_NESTED_SESSION`], so the child never injects rules, runs stop checks, flags the session
/// or ends it.
fn nested(
    store: &mut Store,
    env: &HookEnv<'_>,
    session: &HookSession,
    event: HookEvent,
    claude_id: Option<&str>,
    input: &Value,
    allowed: &AtomicBool,
) -> Result<HookReply> {
    let task = session.task_id.map(|id| store.task(id)).transpose()?;
    let call = Call {
        env,
        session,
        task: task.as_ref(),
        input,
        allowed,
    };
    match event {
        HookEvent::PreToolUse => pre_tool(store, &call),
        HookEvent::PostToolUse => post_tool(store, &call),
        HookEvent::SessionRules | HookEvent::SessionContext => Ok(HookReply::default()),
        HookEvent::SessionStart
        | HookEvent::UserPromptSubmit
        | HookEvent::Stop
        | HookEvent::SessionEnd => {
            store.append_event(
                Actor::Hook,
                session.task_id,
                Some(&session.id),
                EVENT_NESTED_SESSION,
                &json!({
                    "hook": event.claude_name(),
                    "cwd": call.cwd(),
                    "child": claude_id,
                    "reason": call.text("reason"),
                }),
            )?;
            Ok(HookReply::default())
        }
    }
}

/// Moves an `interrupted` task back to the state before it when a hook of the session's own conversation arrives: the
/// session lives, so the interruption was false.
fn heal(store: &mut Store, session: &mut HookSession) -> Result<()> {
    let Some(id) = session.task_id else {
        return Ok(());
    };
    if store.task(id)?.state != TaskState::Interrupted {
        return Ok(());
    }
    if store
        .session_of(id)?
        .is_none_or(|current| current.id != session.id)
    {
        return Ok(());
    }
    if let Err(error) = store.transition(id, &Trigger::SessionAlive, Actor::Hook) {
        note_refused(store, session, &error.to_string());
        return Ok(());
    }
    if session.state != SessionState::Live {
        store.set_session_state(&session.id, SessionState::Live, Actor::Hook)?;
        session.state = SessionState::Live;
    }
    Ok(())
}

fn note_refused(store: &Store, session: &HookSession, error: &str) {
    drop(store.append_event(
        Actor::Hook,
        session.task_id,
        Some(&session.id),
        "session-alive-refused",
        &json!({ "error": error }),
    ));
}

/// Reads the session's new transcript lines and its subagents' into the usage table (`docs/usage.md`). A failure is
/// logged as `usage-error` and never blocks the hook.
fn read_usage(store: &mut Store, env: &HookEnv<'_>, session: &HookSession, input: &Value) {
    let transcript = input
        .get("transcript_path")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .filter(|path| path.is_file());
    let outcome = if let Some(path) = transcript {
        super::usage::read_transcript(store, &path)
    } else {
        let files = super::usage::session_transcripts(env.home.claude_dir(), &session.id);
        super::usage::ingest(store, &files, false)
    };
    let error = match outcome {
        Ok(report) if report.errors.is_empty() => return,
        Ok(report) => report.errors.join("; "),
        Err(error) => format!("{error:#}"),
    };
    drop(store.append_event(
        Actor::Hook,
        session.task_id,
        Some(&session.id),
        EVENT_USAGE_ERROR,
        &json!({ "error": error }),
    ));
}

/// The event a failed usage read logs.
pub const EVENT_USAGE_ERROR: &str = "usage-error";

/// One hook call.
#[derive(Debug, Clone, Copy)]
struct Call<'a> {
    env: &'a HookEnv<'a>,
    session: &'a HookSession,
    task: Option<&'a Task>,
    input: &'a Value,
    allowed: &'a AtomicBool,
}

impl Call<'_> {
    fn text(&self, key: &str) -> Option<&str> {
        self.input.get(key).and_then(Value::as_str)
    }

    fn text_of_input(&self, key: &str) -> Option<&str> {
        self.input.get("tool_input")?.get(key)?.as_str()
    }

    fn cwd(&self) -> String {
        self.text("cwd").map_or_else(
            || {
                std::env::current_dir()
                    .map(|dir| slashed(&dir))
                    .unwrap_or_default()
            },
            str::to_owned,
        )
    }
}

fn task_dir(store: &Store, env: &HookEnv<'_>, task: &Task) -> Result<Option<PathBuf>> {
    if task.in_main {
        return Ok(env
            .config
            .project(task.project())
            .map(|project| env.home.expand(&project.main)));
    }
    Ok(store
        .worktree_of(task.id)?
        .map(|worktree| PathBuf::from(worktree.path)))
}

/// The key `headwork hook` adds to a `session-start` input that came without `--split`: the session loaded a `hooks.json`
/// that runs no other start hook, so this one carries everything.
pub const SINGLE_START: &str = "headwork_single_start";

/// What ends the first of two parts: where to read the rules if the second hook failed.
fn lost_part_note(call: &Call<'_>) -> String {
    let path = rules::rendered_path(call.env.home, &rules_name(call));
    format!(
        "\n\n(If part 2 is not in your context, read all the rules in {}.)",
        slashed(&path)
    )
}

/// The rules as they are sent: the hook strings, and for one too long the pointer to the file written for it. A file that
/// cannot be written leaves the text to be sent as it is.
fn sent_rules(
    store: &Store,
    call: &Call<'_>,
    files: &rules::RuleFiles,
) -> Result<(RulesSent, Vec<String>)> {
    let text = render_rules(store, call, files)?;
    Ok(match rules::delivery(text.clone(), &lost_part_note(call)) {
        Delivered::Whole(text) => (RulesSent::Whole, vec![text]),
        Delivered::Parts(first, second) => {
            drop(files.pointer(call.env.home, &rules_name(call), &text));
            (RulesSent::Parts, vec![first, second])
        }
        Delivered::TooLong(text) => files
            .pointer(call.env.home, &rules_name(call), &text)
            .map_or_else(
                |_| (RulesSent::Whole, vec![text]),
                |pointer| (RulesSent::File, vec![pointer]),
            ),
    })
}

/// Everything a start gives, for a session whose `hooks.json` runs this hook alone: the rules or their pointer, and the
/// item line with the tool hint.
fn single_start(
    store: &Store,
    call: &Call<'_>,
    files: &rules::RuleFiles,
) -> Result<(RulesSent, String, String)> {
    let rules = render_rules(store, call, files)?;
    let rest = format!("{}{}", item_line(store, call), mcp_section(store, call));
    if rules::chars(&rules) + rules::chars(&rest) <= rules::CONTEXT_LIMIT {
        return Ok((RulesSent::Whole, rules, rest));
    }
    Ok(
        match files.pointer(call.env.home, &rules_name(call), &rules) {
            Ok(pointer) => (RulesSent::File, pointer, rest),
            Err(_) => (RulesSent::Whole, rules, rest),
        },
    )
}

/// The name the rendered rules file of this session is written under: its task's, else its role's.
fn rules_name(call: &Call<'_>) -> String {
    call.task.map_or_else(
        || call.session.role.as_str().to_owned(),
        |task| task.name.to_string(),
    )
}

fn render_rules(store: &Store, call: &Call<'_>, files: &rules::RuleFiles) -> Result<String> {
    let env = call.env;
    let dir = call
        .task
        .map(|task| task_dir(store, env, task))
        .transpose()?
        .flatten();
    let parent = call
        .task
        .and_then(|task| task.shape.parent())
        .map(|lead| {
            let lead = store.task(lead)?;
            super::title::shown_of(store, &lead)
        })
        .transpose()?;
    let (epic, analyzer) = match call.task {
        Some(task) => (
            super::epic::explored_epic(store, task)?.is_some(),
            super::analysis::Analyzer::of(store, task)?.is_some(),
        ),
        None => (false, false),
    };
    let card = call.task.zip(dir.as_deref()).map(|(task, dir)| Card {
        task,
        dir,
        parent: parent.as_deref(),
        epic,
        analyzer,
    });
    Ok(files.render(call.session.role, env.config, env.exe, card.as_ref()))
}

fn session_start(store: &mut Store, call: &Call<'_>) -> Result<HookReply> {
    if let Some(task) = call.task
        && task.state == TaskState::Spawning
    {
        let facts = SessionFacts {
            session_matches: call.text("session_id") == Some(call.session.id.as_str())
                && store
                    .session_of(task.id)?
                    .is_some_and(|newest| newest.id == call.session.id),
            launcher_alive: true,
        };
        if let Err(error) = store.transition(task.id, &Trigger::SessionStarted(facts), Actor::Hook)
        {
            note(store, call, &json!({ "session-start": error.to_string() }))?;
        }
    }
    if call.session.state == SessionState::Starting {
        store.set_session_state(&call.session.id, SessionState::Live, Actor::Hook)?;
    }
    let files = rules::current(call.env.home, call.env.config)?;
    let version = store.observe_rules(files.hash(), Actor::Hook)?;
    let (how, strings, rest) = if call.input.get(SINGLE_START).is_some() {
        let (how, rules, rest) = single_start(store, call, &files)?;
        (how, vec![rules], rest)
    } else {
        let (how, strings) = sent_rules(store, call, &files)?;
        (how, strings, String::new())
    };
    let lengths: Vec<usize> = strings.iter().map(|text| rules::chars(text)).collect();
    store.set_rules_seen(
        &call.session.id,
        call.session.task_id,
        &Injection {
            version,
            how,
            strings: &lengths,
            at_start: true,
        },
    )?;
    let first = strings.into_iter().next().unwrap_or_default();
    Ok(HookReply::context(
        HookEvent::SessionStart,
        &format!("{first}{rest}"),
    ))
}

/// The line of a task session's start context naming the backlog item its task works on and, when it has one, the epic,
/// and saying that `item_show` holds their history: empty without a task or an item. A store failure is noted and never
/// fails the hook.
fn item_line(store: &Store, call: &Call<'_>) -> String {
    let Some(task) = call.task else {
        return String::new();
    };
    let found = store.task_items(task.id.0).and_then(|items| {
        let mut ids = items.live;
        ids.extend(items.past);
        let epic = match ids.as_slice() {
            [id] => store.backlog_item(*id)?.parent,
            _ => None,
        };
        Ok((ids, epic))
    });
    match found {
        Ok((ids, _)) if ids.is_empty() => String::new(),
        Ok((ids, epic)) => {
            let items: Vec<String> = ids.iter().map(|id| format!("#{id}")).collect();
            let epic = epic.map_or_else(String::new, |id| format!(" (epic #{id})"));
            format!(
                "\nYour task works on backlog item {}{epic}: call `item_show` on it first; it lists the stored reports and \
                 decisions (`include` adds recaps, asks and reviews), and `item_output_add` attaches yours.\n",
                items.join(", ")
            )
        }
        Err(error) => {
            drop(note(
                store,
                call,
                &json!({ "item-line": error.to_string() }),
            ));
            String::new()
        }
    }
}

/// The MCP tool hint of a task session's start context, built in-process from the tools its server lists: empty for a
/// session without a task, for one with no tools and for a start that kept the process (`compact`, `clear`).
fn mcp_section(store: &Store, call: &Call<'_>) -> String {
    if call.task.is_none() || !matches!(call.text("source"), None | Some("startup" | "resume")) {
        return String::new();
    }
    let identity = Identity::recorded(call.session.id.clone(), call.session.role);
    let tools = ToolView::new(store, call.env.config, &identity).names();
    if tools.is_empty() {
        return String::new();
    }
    format!(
        "
{}
",
        super::mcp_missing::hint_line(&tools, &slashed(call.env.exe))
    )
}

/// A prompt Claude sends on its own: it starts no turn and is no word of the user.
enum Notice {
    /// Background tasks sent notifications (`<task-notification>` blocks, one or more in the prompt).
    Task {
        /// The task id of the first block.
        id: Option<String>,
        /// Whether the first block ends its task: a `Monitor`'s event (with an `<event>`) leaves it running.
        ends: bool,
        /// The task ids of every block that ends its task.
        ended: Vec<String>,
    },
    /// A subagent's final report relayed as a message (`<agent-message from="...">`), naming the subagent.
    Handback {
        /// The subagent named by the first message.
        id: Option<String>,
        /// Every subagent a message names, then every final task id of the notifications that follow.
        ended: Vec<String>,
    },
    /// A bare `<system-reminder>` block, such as the tools used before a summary.
    Reminder,
}

impl Notice {
    fn task(notifications: &str) -> Self {
        let blocks: Vec<(Option<String>, bool)> = notifications
            .split("<task-notification")
            .filter(|block| block.contains("<task-id>"))
            .map(|block| {
                let body = block
                    .split_once("</task-notification>")
                    .map_or(block, |(body, _)| body);
                (
                    tag_between(body, "<task-id>", "</task-id>"),
                    !body.contains("<event>"),
                )
            })
            .collect();
        let (id, ends) = blocks.first().cloned().unwrap_or((None, true));
        let ended = blocks
            .into_iter()
            .filter_map(|(id, ends)| id.filter(|_| ends))
            .collect();
        Self::Task { id, ends, ended }
    }

    fn agents(text: &str) -> Vec<String> {
        text.split("<agent-message")
            .skip(1)
            .filter_map(|block| tag_between(block, "from=\"", "\""))
            .collect()
    }

    fn handback(text: &str) -> Self {
        let mut ended = Self::agents(text);
        let id = ended.first().cloned();
        if let Some((_, rest)) = text.split_once("<task-notification")
            && let Self::Task { ended: tasks, .. } = Self::task(rest)
        {
            ended.extend(tasks);
        }
        Self::Handback { id, ended }
    }

    fn of(text: &str) -> Option<Self> {
        let trimmed = text.trim_start();
        let mut body = trimmed;
        while body.starts_with("<system-reminder>")
            && let Some((_, rest)) = body.split_once("</system-reminder>")
        {
            body = rest.trim_start();
        }
        let body = body
            .strip_prefix("Another Claude session sent a message:")
            .map_or(body, str::trim_start);
        if body.starts_with("<agent-message") {
            return Some(Self::handback(body));
        }
        if body.starts_with("<task-notification") {
            let mut notice = Self::task(body);
            if let Self::Task { ended, .. } = &mut notice {
                ended.extend(Self::agents(body));
            }
            return Some(notice);
        }
        if trimmed.starts_with("<system-reminder>")
            && let Some((_, rest)) = trimmed.split_once("<task-notification")
        {
            return Some(Self::task(rest));
        }
        (trimmed.starts_with("<system-reminder>")
            && trimmed.trim_end().ends_with("</system-reminder>"))
        .then_some(Self::Reminder)
    }

    /// Whether it ends the work it names: a `Monitor`'s event notifications (with an `<event>`) leave it running.
    const fn is_final(&self) -> bool {
        !matches!(self, Self::Task { ends: false, .. })
    }

    /// The ids of the background work it ends: every final notification block, or the subagent a hand-back names.
    fn ended(&self) -> Vec<&str> {
        match self {
            Self::Task { ended, .. } | Self::Handback { ended, .. } => {
                ended.iter().map(String::as_str).collect()
            }
            Self::Reminder => Vec::new(),
        }
    }

    fn agent(&self) -> Option<&str> {
        match self {
            Self::Task { id, .. } | Self::Handback { id, .. } => id.as_deref(),
            Self::Reminder => None,
        }
    }
}

fn tag_between(text: &str, open: &str, close: &str) -> Option<String> {
    let (_, rest) = text.split_once(open)?;
    let (inner, _) = rest.split_once(close)?;
    Some(inner.trim().to_owned())
}

fn prompt(store: &mut Store, call: &Call<'_>) -> Result<HookReply> {
    let text = call.text("prompt").unwrap_or_default();
    let kind = Notice::of(text);
    let typed_comment = headwork_core::pr_comments::is_typed_line(text);
    let quiet_line = headwork_core::quiet::is_headwork_line(text)
        || headwork_core::quiet::is_terminal_reply(text);
    let notification = kind.is_some() || typed_comment || quiet_line;
    let head = (kind.is_none() && text.trim_start().starts_with('<'))
        .then(|| text.trim_start().chars().take(120).collect::<String>());
    let from = text
        .strip_prefix("<cross-session-message")
        .and_then(|rest| rest.split_once("from-name=\""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(name, _)| name.to_owned());
    store.append_event(
        Actor::Hook,
        call.session.task_id,
        Some(&call.session.id),
        EVENT_PROMPT,
        &json!({
            "cross_session": text.starts_with("<cross-session-message"),
            "from": from,
            "notification": notification,
            "agent": kind.as_ref().and_then(Notice::agent),
            "final": kind.as_ref().is_none_or(Notice::is_final),
            "ended": kind.as_ref().map(Notice::ended).unwrap_or_default(),
            "neutral": typed_comment || quiet_line || matches!(kind, Some(Notice::Reminder)),
            "pr_comment": typed_comment,
            "head": head,
        }),
    )?;
    if !text.starts_with("<cross-session-message")
        && !notification
        && store.supersede_session_asks(
            &call.session.id,
            Actor::Hook,
            headwork_store::SupersedeReason::UserTypedPast,
        )? > 0
        && let Some(task) = call.task
        && task.state == TaskState::NeedsUser
    {
        lenient(store.transition(task.id, &Trigger::AskAnswered, Actor::Hook))?;
        if let Some(surface) = &call.session.host_surface
            && let Err(error) = call.env.host.clear_blocked(&SurfaceId(surface.clone()))
        {
            note(store, call, &json!({ "blocked-state": error.to_string() }))?;
        }
    }
    let mut waiting = waiting_parts(store, call.task)?;
    if !text.starts_with("<cross-session-message") && !notification {
        waiting.push_str(&review_trigger(store, call, text)?);
        waiting.push_str(&flag_prompt(store, call, text)?);
    }
    if !text.starts_with("<cross-session-message") && !notification {
        waiting.push_str(&context_nudge(store, call)?);
    }
    if let Some(task) = call.task
        && task.keep != store.task(task.id)?.keep
    {
        return Ok(HookReply::context(HookEvent::UserPromptSubmit, &waiting));
    }
    let files = rules::current(call.env.home, call.env.config)?;
    let version = store.observe_rules(files.hash(), Actor::Hook)?;
    if call.session.rules_seen >= version {
        if waiting.is_empty() {
            return Ok(HookReply::default());
        }
        return Ok(HookReply::context(HookEvent::UserPromptSubmit, &waiting));
    }
    let rules = render_rules(store, call, &files)?;
    let header = format!(
        "headwork: your rules changed (version {version}); they replace the earlier ones.\n\n"
    );
    let mut how = RulesSent::Whole;
    let mut length = rules::chars(&rules);
    let mut text = format!("{header}{rules}{waiting}");
    if rules::chars(&text) > rules::CONTEXT_LIMIT
        && let Ok(pointer) = files.pointer(call.env.home, &rules_name(call), &rules)
    {
        how = RulesSent::File;
        length = rules::chars(&pointer);
        text = format!("{header}{pointer}{waiting}");
    }
    store.set_rules_seen(
        &call.session.id,
        call.session.task_id,
        &Injection {
            version,
            how,
            strings: &[length],
            at_start: false,
        },
    )?;
    Ok(HookReply::context(HookEvent::UserPromptSubmit, &text))
}

/// The event a context nudge logs, with the step and the context in tokens.
pub const EVENT_CONTEXT_NUDGE: &str = "context-nudge";

/// One line telling a long worker, lead or part session to delegate, when its newest main-session response holds
/// `[usage] nudge_context_k` thousand tokens or more and it was not nudged at that step yet (`docs/usage.md`). Empty
/// for a review task, for every other session and while the key is `0`.
fn context_nudge(store: &mut Store, call: &Call<'_>) -> Result<String> {
    let usage = &call.env.config.usage;
    if usage.nudge_context_k == 0 || call.task.is_some_and(|task| task.kind == REVIEW_KIND) {
        return Ok(String::new());
    }
    read_usage(store, call.env, call.session, call.input);
    let Some(context) = store.latest_context(&call.session.id)? else {
        return Ok(String::new());
    };
    let last = store
        .session_event(&call.session.id, EVENT_CONTEXT_NUDGE)?
        .and_then(|data| data.get("step").and_then(Value::as_u64));
    let Some(step) = usage.nudge_step(context, last) else {
        return Ok(String::new());
    };
    store.append_event(
        Actor::Hook,
        call.session.task_id,
        Some(&call.session.id),
        EVENT_CONTEXT_NUDGE,
        &json!({ "step": step, "context": context }),
    )?;
    Ok(format!(
        "\nheadwork: your context is {}k tokens and every turn re-reads it: hand the next read-heavy step (exploring, \
         builds, test runs, routine edits) to a `general-purpose` subagent on Sonnet, or run /compact.\n",
        context / 1000
    ))
}

/// The user's `review [<flow>] <level> [<focus>]` in a lead's or a part's tab (`docs/review-flows.md`, section 3):
/// stores a `requested` review and tells the session to call `review_start`. A near miss gets a hint, a review already
/// open its state, and a flow that does not load its problems; no review is stored then. Empty for every other prompt
/// and session (a reviewer part included), and while `[reviews] enabled` is off.
fn review_trigger(store: &mut Store, call: &Call<'_>, prompt: &str) -> Result<String> {
    let config = call.env.config;
    let Some(task) = call.task.filter(|task| super::review::reviewable(task)) else {
        return Ok(String::new());
    };
    let command = match parse_command(prompt) {
        ParsedCommand::Other => return Ok(String::new()),
        ParsedCommand::NearMiss(hint) => {
            return Ok(format!(
                "\nheadwork: this looks like a review request but is not one, so no review started. {hint}\n"
            ));
        }
        ParsedCommand::Review(command) => command,
    };
    let flow = command.flow.as_ref().map_or_else(
        || config.reviews.flow_for(&task.kind).to_owned(),
        ToString::to_string,
    );
    let allowed = config.project(task.project()).map_or_else(
        || config.models.allowed.clone(),
        |project| config.allowed_models(project),
    );
    if let Err(problem) = super::flows::load_flow(call.env.home.root(), &flow, &allowed) {
        return Ok(format!(
            "\nheadwork: the user asked for a review, but {problem}; no review started. Tell the user.\n"
        ));
    }
    let level = command.level;
    match store.request_review(task.id, &flow, level, &command.focus, Actor::Hook) {
        Ok(review) => {
            let focus = if command.focus.is_empty() {
                String::new()
            } else {
                format!(" Focus: {}.", command.focus)
            };
            Ok(format!(
                "\nheadwork: the user asked for a level-{level} review (review {}) with the flow `{flow}`.{focus} Commit your \
                 work, then call the headwork `review_start` tool now.\n",
                review.id
            ))
        }
        Err(ReviewError::Running { id, state }) => Ok(format!(
            "\nheadwork: the user asked for a review, but review {id} of this task is still {state}; tell the user it \
             must finish first. No new review started.\n"
        )),
        Err(error) => Err(error.into()),
    }
}

/// The user's `silent`, `confirm`, `no review`, `merge auto`, `merge ask`, `release` or `keep` in a task's tab: sets the task's
/// close mode, clears its planned review, sets its merge mode or releases a standing session, logs it and tells the
/// session. The close and review words apply to leads only; the merge words, `release` and `keep` to any task, and `merge auto`
/// runs the same `check_merge` a spawn does. Empty for every other prompt and session.
fn flag_prompt(store: &mut Store, call: &Call<'_>, prompt: &str) -> Result<String> {
    let Some(task) = call.task else {
        return Ok(String::new());
    };
    let Some(parsed) = headwork_core::flags::parse_flag_prompt(prompt) else {
        return Ok(String::new());
    };
    if parsed == headwork_core::flags::FlagPrompt::Release {
        return release_prompt(store, call, task);
    }
    if parsed == headwork_core::flags::FlagPrompt::Keep {
        return keep_prompt(store, call, task);
    }
    if let Some(mode) = parsed.merge() {
        return merge_prompt(store, call, task, parsed.words(), mode);
    }
    if !task.shape.is_lead() {
        return Ok(String::new());
    }
    if parsed == headwork_core::flags::FlagPrompt::Silent && store.task(task.id)?.keep {
        return Ok("
headwork: the user typed `silent`, but a standing session never closes silently; nothing changed. `release` comes first.
"
        .to_owned());
    }
    let reply = format!(
        "
headwork: the user set this task to {}.
",
        parsed.words()
    );
    if let Some(mode) = parsed.close() {
        store.set_task_close(task.id, mode, headwork_core::DecidedBy::User, Actor::User)?;
    } else {
        store.set_review_plan(task.id, None, headwork_core::DecidedBy::User, Actor::User)?;
    }
    Ok(reply)
}

/// The user's `keep`: sets the task's `keep` (`keep-set`, via `tab`), and the reply carries the worker rules'
/// `## Standing session` section; the session's next rules injection renders the standing rules. A task that is already a
/// standing session, one that is dropped, closing or closed, and a `silent` one are left alone.
fn keep_prompt(store: &mut Store, call: &Call<'_>, task: &Task) -> Result<String> {
    let now = store.task(task.id)?;
    let refused = |reason: String| {
        format!(
            "
headwork: the user typed `keep`, but {reason}; nothing changed.
"
        )
    };
    if let Some(reason) = super::standing::keep_refusal(&now) {
        return Ok(refused(reason));
    }
    let max = call.env.config.standing.max;
    let set = super::standing::keep(
        store,
        Actor::User,
        task.id,
        super::standing::KeepVia::Tab,
        max,
    );
    match set {
        Ok(true) => {}
        Ok(false) => {
            return Ok(refused(
                "this task is already a standing session".to_owned(),
            ));
        }
        Err(error) => return Ok(refused(format!("{error:#}"))),
    }
    let task = store.task(task.id)?;
    let files = rules::current(call.env.home, call.env.config)?;
    let dir = task_dir(store, call.env, &task)?.unwrap_or_default();
    let card = Card {
        task: &task,
        dir: &dir,
        parent: None,
        epic: false,
        analyzer: false,
    };
    let section = files.filled_worker_section(
        rules::STANDING_HEADING,
        call.env.config,
        call.env.exe,
        Some(&card),
    );
    Ok(format!(
        "
headwork: the user made this task a standing session: keep is set and `Closing yourself` no longer applies. Stay open \
until the user releases you:

{section}"
    ))
}

/// The user's `release`: clears the task's `keep` (`keep-cleared`, via `tab`), and the reply carries the worker rules'
/// `## Closing yourself` section; the session's next rules injection renders the plain worker rules. A task that is no
/// standing session, and one already dropped, closing or closed, is left alone.
fn release_prompt(store: &mut Store, call: &Call<'_>, task: &Task) -> Result<String> {
    let now = store.task(task.id)?.state;
    if matches!(
        now,
        TaskState::Closing | TaskState::Closed | TaskState::Dropped
    ) {
        return Ok(format!(
            "
headwork: the user typed `release`, but this task is {now}; nothing changed.
"
        ));
    }
    if !super::standing::release(
        store,
        Actor::User,
        task.id,
        super::standing::ReleaseVia::Tab,
    )? {
        return Ok("
headwork: the user typed `release`, but this task is no standing session; nothing changed.
"
        .to_owned());
    }
    let task = store.task(task.id)?;
    let files = rules::current(call.env.home, call.env.config)?;
    let dir = task_dir(store, call.env, &task)?.unwrap_or_default();
    let card = Card {
        task: &task,
        dir: &dir,
        parent: None,
        epic: false,
        analyzer: false,
    };
    let section = files.filled_worker_section(
        rules::CLOSING_HEADING,
        call.env.config,
        call.env.exe,
        Some(&card),
    );
    Ok(format!(
        "
headwork: the user released this standing session: keep is cleared and the `Standing session` rules no longer apply. \
Finish what is open, then close yourself:

{section}"
    ))
}

/// The user's `merge auto` or `merge ask`: a refused `auto` keeps the mode and logs `flags-refused`; an accepted one
/// sets it and the reply carries the worker rules' `## Merge when clean` section (`auto`) or says it no longer applies.
fn merge_prompt(
    store: &mut Store,
    call: &Call<'_>,
    task: &Task,
    words: &str,
    mode: MergeMode,
) -> Result<String> {
    let task = store.task(task.id)?;
    if let Some(refusal) = super::flags::merge_refusal(call.env.config, &task, mode) {
        store.append_event(
            Actor::Hook,
            Some(task.id),
            None,
            headwork_store::EVENT_FLAGS_REFUSED,
            &json!({ "words": words, "reason": refusal.to_string() }),
        )?;
        return Ok(format!(
            "
headwork: the user asked for {words}, but {refusal}; the task stays on `merge {}`.
",
            task.merge
        ));
    }
    store.set_task_merge(task.id, mode, headwork_core::DecidedBy::User, Actor::User)?;
    let mut reply = format!(
        "
headwork: the user set this task to {words}.
"
    );
    match mode {
        MergeMode::Auto => {
            let files = rules::current(call.env.home, call.env.config)?;
            reply.push_str(&files.worker_section(rules::MERGE_WHEN_CLEAN_HEADING));
        }
        MergeMode::Ask => reply.push_str(
            "The `Merge when clean` rules no longer apply: raise the `Merge` ask and let the user merge.
",
        ),
    }
    Ok(reply)
}

/// For a lead, one line per part that waits on the user (its state is `needs_user` or an ask of it waits), so the
/// lead can point the user at that part's tab (`docs/leads.md`, section 4). Empty for every other session.
fn waiting_parts(store: &Store, task: Option<&Task>) -> Result<String> {
    let Some(lead) = task.filter(|task| task.shape.is_lead()) else {
        return Ok(String::new());
    };
    let mut text = String::new();
    for id in store.parts(lead.id)? {
        let part = store.task(id)?;
        if matches!(part.state, TaskState::Closing | TaskState::Closed) {
            continue;
        }
        if part.state == TaskState::NeedsUser || store.has_waiting_ask(id)? {
            text.push_str("\nheadwork: part `");
            text.push_str(&part.name.to_string());
            text.push_str("` waits for the user in its tab.");
        }
    }
    Ok(text)
}

/// Where Claude Code puts the worktrees of `Agent` subagents started with `isolation: "worktree"`, under the main
/// checkout; a worker may write them for its project.
const SUBAGENT_WORKTREES: &str = ".claude/worktrees";

/// The guard's view of the calling session.
///
/// # Errors
///
/// Fails when the store fails.
pub fn scope_for(
    store: &Store,
    env: &HookEnv<'_>,
    role: Role,
    task: Option<&Task>,
    cwd: &str,
    command: Option<&str>,
) -> Result<Scope> {
    let config = env.config;
    let mut writable: Vec<GuardPath> = config
        .hooks
        .writable
        .iter()
        .map(|dir| GuardPath::new(&slashed(&env.home.expand(dir))))
        .collect();
    writable.push(GuardPath::new(&slashed(env.temp)));
    let mut scope = Scope {
        role: Some(role),
        cwd: cwd.to_owned(),
        default_branches: DEFAULT_BRANCHES
            .iter()
            .map(|branch| (*branch).to_owned())
            .collect(),
        places: Places {
            home: Some(slashed(&env.home.expand("~"))),
            temp: Some(slashed(env.temp)),
        },
        plugin_machine_wide: super::doctor::plugin_enabled_in(env.home.claude_dir()),
        ..Scope::default()
    };
    match role {
        Role::Console => {
            writable = vec![
                GuardPath::new(&slashed(env.temp)),
                GuardPath::new(&slashed(&env.home.config_path())),
            ];
            scope.scripts = console_scripts(config);
        }
        Role::Desk => {
            writable = Vec::new();
            desk_scope(&mut scope, store, env)?;
        }
        Role::Worker => {
            if let Some(task) = task {
                if let Some(dir) = task_dir(store, env, task)? {
                    writable.push(GuardPath::new(&slashed(&dir)));
                }
                writable.extend(
                    store
                        .helper_worktrees(task.id)?
                        .iter()
                        .map(|helper| GuardPath::new(&slashed(Path::new(&helper.path)))),
                );
                task_facts(&mut scope, store, env, task, command)?;
                scope.output_items = super::outputs::output_targets(store, task)?.allowed;
                if let Some(project) = config.project(task.project()) {
                    let main = env.home.expand(&project.main);
                    writable.push(GuardPath::new(&slashed(&main.join(SUBAGENT_WORKTREES))));
                    scope.main_checkout = Some(GuardPath::new(&slashed(&main)));
                    scope.may_install = project.install;
                    scope.read_only = project
                        .read_only_paths
                        .iter()
                        .map(|dir| GuardPath::new(&slashed(&env.home.expand(dir))))
                        .collect();
                    scope.extra_writable = extra_writable_of(env, task, project, &scope.places);
                    scope.own_delivery = matches!(project.deliver, Delivery::Command(_));
                    scope.allowed_repos = project
                        .allowed_repos
                        .iter()
                        .map(|repo| repo.as_str().to_owned())
                        .collect();
                }
            }
            if let Some(command) = command
                && names_program(command, "git")
            {
                scope.branch = env.git.branch(cwd);
                if scope.branch.as_deref() == Some("HEAD") {
                    scope.rebasing = env.git.rebasing(cwd);
                }
                if command.contains("push") {
                    scope.remotes = env.git.remotes(cwd);
                }
            }
        }
    }
    scope.user_only = config.all_user_only();
    scope.user_only_except = config.all_user_only_except();
    scope.enforced = enforced_rules(config);
    scope.writable = writable;
    Ok(scope)
}

/// What the rule `release-raw` needs, read only for a line that names `gh` and a workflow or a release.
///
/// These are the repository headwork is released from and the folders of the other projects: their main checkouts and
/// recorded worktrees.
///
/// # Errors
///
/// Fails when the store fails.
pub fn release_facts(
    scope: &mut Scope,
    store: &Store,
    env: &HookEnv<'_>,
    command: &str,
) -> Result<()> {
    let Some(repo) = env.config.update_repo() else {
        return Ok(());
    };
    if !names_program(command, "gh")
        || !["workflow", "release"]
            .iter()
            .any(|word| command.contains(word))
    {
        return Ok(());
    }
    scope.release_repo = Some(repo.as_str().to_owned());
    let released = &env.config.update.project;
    scope.other_projects = env
        .config
        .projects
        .iter()
        .filter(|(name, _)| *name != released)
        .map(|(_, project)| GuardPath::new(&slashed(&env.home.expand(&project.main))))
        .collect();
    for (task, worktree, _) in store.recorded_worktrees()? {
        if store.task(task)?.project() != released {
            scope
                .other_projects
                .push(GuardPath::new(&slashed(Path::new(&worktree.path))));
        }
    }
    Ok(())
}

/// What the desk's guard needs: the main checkouts, the project folders it may not change (those and every recorded worktree), the
/// store files it may not write and the delivery scripts it may not run.
fn desk_scope(scope: &mut Scope, store: &Store, env: &HookEnv<'_>) -> Result<()> {
    scope.scripts = console_scripts(env.config);
    scope.main_checkouts = env
        .config
        .projects
        .values()
        .map(|project| GuardPath::new(&slashed(&env.home.expand(&project.main))))
        .collect();
    scope.projects = scope
        .main_checkouts
        .iter()
        .cloned()
        .chain(
            store
                .recorded_worktrees()?
                .iter()
                .map(|(_, worktree, _)| GuardPath::new(&slashed(Path::new(&worktree.path)))),
        )
        .collect();
    let root = env.home.root();
    scope.protected = [
        "state.db",
        "state.db-wal",
        "state.db-shm",
        "state.db-journal",
    ]
    .iter()
    .map(|file| GuardPath::new(&slashed(&root.join(file))))
    .collect();
    Ok(())
}

/// Whether `command` has `program` as a word of its own: the program itself or a path ending in it (`git`, `/usr/bin/git`,
/// `git.exe`), not a longer word that contains it (`github`, `digit`). Words end at white space, quotes and shell operators, so
/// `bash -c "git status"` and `$(gh pr list)` name them.
fn names_program(command: &str, program: &str) -> bool {
    command
        .split(|c: char| c.is_whitespace() || ";&|()<>`\"'$={}".contains(c))
        .filter(|word| !word.is_empty())
        .any(|word| {
            let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
            let name = name.strip_suffix(".exe").unwrap_or(name);
            name.eq_ignore_ascii_case(program)
        })
}

/// The delivery and worktree scripts of every project, by their first word, which the console may not run.
fn console_scripts(config: &Config) -> Vec<String> {
    let mut scripts: Vec<String> = config
        .projects
        .values()
        .flat_map(|project| {
            let deliver = match &project.deliver {
                Delivery::Command(command) => Some(command.as_str()),
                Delivery::Pr => None,
            };
            let worktrees = [&project.worktree_new, &project.worktree_remove]
                .into_iter()
                .filter_map(|worktree| match worktree {
                    WorktreeCommand::Command(command) => Some(command.as_str()),
                    WorktreeCommand::Builtin => None,
                });
            deliver.into_iter().chain(worktrees).collect::<Vec<_>>()
        })
        .filter_map(|command| command.split_whitespace().next().map(str::to_owned))
        .collect();
    scripts.sort();
    scripts.dedup();
    scripts
}

/// The rules whose denies block under `config`.
fn enforced_rules(config: &Config) -> Vec<RuleId> {
    RuleId::ALL
        .iter()
        .copied()
        .filter(|rule| config.hooks.enforces(*rule))
        .collect()
}

/// The facts of a worker's task: its Fable allowance, allowed user-only commands, name and kind flags.
fn task_facts(
    scope: &mut Scope,
    store: &Store,
    env: &HookEnv<'_>,
    task: &Task,
    command: Option<&str>,
) -> Result<()> {
    scope.fable_allowed = store.fable_allowed(task.id)?;
    scope.allowed_user_only = store.user_only_allowed(task.id)?;
    scope.task_name = Some(task.name.to_string());
    scope.reviewer = task.kind == REVIEW_KIND;
    scope.explorer = task.kind == EXPLORE_KIND;
    let deliver = env
        .config
        .project(task.project())
        .and_then(|project| match &project.deliver {
            Delivery::Command(text) => Some(text.as_str()),
            Delivery::Pr => None,
        });
    scope.deliver_command = deliver.map(str::to_owned);
    let mentions_delivery = command
        .zip(deliver)
        .is_some_and(|(command, deliver)| names_delivery(command, deliver));
    let mentions_gh = command.is_some_and(|command| names_program(command, "gh"));
    let mentions_merge = command.is_some_and(|command| command.contains("--merge"));
    if mentions_gh || mentions_delivery || mentions_merge {
        scope.merge_ask = merge_ask_facts(store, task);
    }
    Ok(())
}

/// Whether `command` names the project's delivery command `deliver` (its script, by file name).
fn names_delivery(command: &str, deliver: &str) -> bool {
    deliver
        .split_whitespace()
        .next()
        .and_then(|script| script.rsplit(['/', '\\']).next())
        .is_some_and(|name| !name.is_empty() && command.contains(name))
}

/// The facts of the rules `merge-ask-unanswered` and `merge-auto-comment`, decided by `guard::merge_ask`: whether a
/// `Merge` ask of the task is answered and how many comments of the user's wait for a `pr_reply`.
fn merge_ask_facts(store: &Store, task: &Task) -> MergeAsk {
    let answered = store
        .review_answered(task.id)
        .map_err(|error| error.to_string());
    let comments = store
        .unanswered_pr_comments(task.id)
        .map(|rows| rows.len())
        .map_err(|error| error.to_string());
    let verdict = headwork_core::guard::merge_ask(task.merge, answered, comments);
    match (store.loop_of(task.id), verdict) {
        (Ok(Some(_)), _) => MergeAsk::LoopUnchecked,
        (Ok(None), verdict) => verdict,
        (Err(error), _) => MergeAsk::Unread(error.to_string()),
    }
}

/// The paths outside its folder a task may write: its project's `extra_writable` for its kind, and the files its brief
/// lists on its `Writes:` lines below `hooks.brief_writable` or the home's `epics`, `ideas` and `reports` folders, where
/// notes lie when no root is set (none when the brief cannot be read).
fn extra_writable_of(
    env: &HookEnv<'_>,
    task: &Task,
    project: &ProjectConfig,
    places: &Places,
) -> Vec<GuardPath> {
    let mut grants: Vec<GuardPath> = project
        .extra_writable
        .iter()
        .filter(|grant| grant.applies_to(&task.kind))
        .map(|grant| GuardPath::new(&slashed(&env.home.expand(&grant.path))))
        .collect();
    let mut roots: Vec<GuardPath> = env
        .config
        .hooks
        .brief_writable
        .iter()
        .map(|dir| GuardPath::new(&slashed(&env.home.expand(dir))))
        .collect();
    roots.extend(
        super::epic::home_notes_dirs(env.home)
            .iter()
            .map(|dir| GuardPath::new(&slashed(dir))),
    );
    if let Ok(brief) = std::fs::read_to_string(&task.brief_path) {
        grants.extend(brief_grants(&brief, &roots, places));
    }
    grants
}

fn tool_call<'a>(name: &'a str, input: &'a Value) -> ToolCall<'a> {
    let text = |key: &str| input.get(key).and_then(Value::as_str);
    match name {
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => text("file_path")
            .or_else(|| text("notebook_path"))
            .map_or(ToolCall::Other, |path| ToolCall::Write { tool: name, path }),
        "Bash" | "Monitor" => {
            text("command").map_or(ToolCall::Other, |command| ToolCall::Bash { command })
        }
        "PowerShell" => {
            text("command").map_or(ToolCall::Other, |command| ToolCall::PowerShell { command })
        }
        "Skill" => text("skill").map_or(ToolCall::Other, |name| ToolCall::Skill { name }),
        "Agent" | "Task" => ToolCall::Agent {
            tool: name,
            model: text("model"),
            reason: text("prompt").is_some_and(has_opus_reason),
        },
        "Workflow" => ToolCall::Agent {
            tool: name,
            model: text("script")
                .filter(|script| {
                    [
                        "model: 'fable'",
                        "model: \"fable\"",
                        "model:'fable'",
                        "model:\"fable\"",
                    ]
                    .iter()
                    .any(|form| script.contains(form))
                })
                .map(|_| "fable"),
            reason: false,
        },
        _ => ToolCall::Other,
    }
}

fn has_opus_reason(prompt: &str) -> bool {
    prompt.lines().any(|line| {
        line.trim()
            .to_ascii_lowercase()
            .starts_with("opus because:")
    })
}

pub(super) fn questions(input: &Value) -> Vec<(String, String, Vec<String>)> {
    input
        .get("questions")
        .and_then(Value::as_array)
        .map(|questions| {
            questions
                .iter()
                .map(|question| {
                    let text = |key: &str| {
                        question
                            .get(key)
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned()
                    };
                    let options = question
                        .get("options")
                        .and_then(Value::as_array)
                        .map(|options| {
                            options
                                .iter()
                                .filter_map(|option| {
                                    option
                                        .get("label")
                                        .and_then(Value::as_str)
                                        .or_else(|| option.as_str())
                                        .map(str::to_owned)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    (text("question"), text("header"), options)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn pre_tool(store: &mut Store, call: &Call<'_>) -> Result<HookReply> {
    let tool = call.text("tool_name").unwrap_or_default();
    let empty = Value::Null;
    let tool_input = call.input.get("tool_input").unwrap_or(&empty);
    if let Err(error) = note_pending_worktree_adds(store, call, tool) {
        note(
            store,
            call,
            &json!({ "worktree-add-pending": error.to_string() }),
        )?;
    }
    if tool_input
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(reads_ticket_tables)
    {
        store.append_event(
            Actor::Hook,
            call.session.task_id,
            Some(&call.session.id),
            EVENT_TICKET_DB_READ,
            &json!({ "tool": tool }),
        )?;
    }
    if tool == "PushNotification" {
        store.append_event(
            Actor::Hook,
            call.session.task_id,
            Some(&call.session.id),
            EVENT_TOOL_PRE,
            &tool_used(tool, Some(tool_input)),
        )?;
        return Ok(HookReply::default());
    }
    let decision = if tool == "AskUserQuestion" {
        ask_decision(store, call, tool_input)?
    } else {
        let parsed = tool_call(tool, tool_input);
        let command = match parsed {
            ToolCall::Bash { command, .. } => Some(command),
            ToolCall::Write { .. }
            | ToolCall::PowerShell { .. }
            | ToolCall::Skill { .. }
            | ToolCall::Agent { .. }
            | ToolCall::Other => None,
        };
        let mut scope = scope_for(
            store,
            call.env,
            call.session.role,
            call.task,
            &call.cwd(),
            command,
        )?;
        if let ToolCall::Bash { command, .. } | ToolCall::PowerShell { command } = parsed {
            release_facts(&mut scope, store, call.env, command)?;
        }
        if call.session.role == Role::Desk {
            scope.typed_prompt = store.newest_prompt_typed(&call.session.id).unwrap_or(false);
        }
        if let Some(pad) = call.text("scratchpad_dir") {
            scope.writable.push(GuardPath::new(pad));
        }
        check_tool(&scope, &parsed)
    };
    if let Decision::Rewrite(rewrite) = &decision {
        return rewritten(store, call, tool, tool_input, rewrite);
    }
    let reply = decide(
        store,
        call,
        HookEvent::PreToolUse,
        tool,
        summary(tool, tool_input).as_deref(),
        &decision,
    )?;
    if tool == "AskUserQuestion" && reply.exit == 0 {
        call.allowed.store(true, Ordering::Release);
        open_ask(store, call, tool_input)?;
        free_session_while_asking(store, call)?;
    }
    if reply.exit == 0
        && matches!(call.session.role, Role::Console | Role::Desk)
        && let ToolCall::Write { path, .. } = tool_call(tool, tool_input)
    {
        keep_config_copy(store, call, path)?;
    }
    if tool == "SendMessage"
        && reply.exit == 0
        && let Some(unsent) = unsent_to_console(store, call, tool_input)?
    {
        return Ok(unsent);
    }
    Ok(reply)
}

/// The copy of `config.toml` the hook keeps before each console edit of it, beside it.
pub const CONSOLE_CONFIG_BACKUP: &str = "config.toml.console-backup";

/// Before the console edits `<home>/config.toml`, copies it to [`CONSOLE_CONFIG_BACKUP`], so a failing `config check`
/// can be undone. A copy that fails is noted and never stops the edit.
fn keep_config_copy(store: &Store, call: &Call<'_>, path: &str) -> Result<()> {
    let config = call.env.home.config_path();
    let places = Places {
        home: Some(slashed(&call.env.home.expand("~"))),
        temp: Some(slashed(call.env.temp)),
    };
    let target = places.resolve(&call.cwd(), path);
    if target != GuardPath::new(&slashed(&config)) || !config.is_file() {
        return Ok(());
    }
    let backup = config.with_file_name(CONSOLE_CONFIG_BACKUP);
    if let Err(error) = std::fs::copy(&config, &backup) {
        note(
            store,
            call,
            &json!({ "console-config-backup": error.to_string() }),
        )?;
    }
    Ok(())
}

/// The event of a session message to the console or to `headwork` that was stopped, with its `to` and `message`.
pub const EVENT_UNSENT: &str = "message-unsent";

/// Why such a message is stopped: what the session does instead.
pub const UNSENT_REASON: &str = "headwork: no session takes this message (the console is the user's tool, not a \
     channel); it is kept in the event log and was not sent. Your report on the ticket (`item_output_add`, kind \
     `report`) and the `report` tool reach the user through the console and the notifier. A lead or a part proposes other \
     work with `backlog_add`; any other worker names it in its report.";

/// The addresses no session takes messages at.
const UNSENT_ADDRESSES: &[&str] = &["console", "desk", "headwork"];

/// Stops a worker's session message to `console` or `headwork`: the console is not a channel and no session is
/// `headwork`. The message is logged as [`EVENT_UNSENT`] and the call is refused with [`UNSENT_REASON`].
fn unsent_to_console(
    store: &Store,
    call: &Call<'_>,
    tool_input: &Value,
) -> Result<Option<HookReply>> {
    if call.session.role != Role::Worker {
        return Ok(None);
    }
    let Some(to) = tool_input.get("to").and_then(Value::as_str) else {
        return Ok(None);
    };
    let bare = headwork_core::names::bare_address(to);
    if !UNSENT_ADDRESSES.contains(&bare) {
        return Ok(None);
    }
    store.append_event(
        Actor::Hook,
        call.session.task_id,
        Some(&call.session.id),
        EVENT_UNSENT,
        &json!({ "to": to, "message": tool_input.get("message") }),
    )?;
    Ok(Some(HookReply {
        stdout: None,
        stderr: Some(UNSENT_REASON.to_owned()),
        exit: 2,
        refused: true,
    }))
}

/// How old a `PushNotification` of the current turn may be and still count for an ask, in seconds.
pub const PUSH_TURN_WINDOW_SECS: u32 = 600;

/// How often an ask with no push yet looks again while it waits `[hooks] push_settle_ms`.
const PUSH_SETTLE_POLL: Duration = Duration::from_millis(50);

/// Whether the session pushed this turn, looking again for up to `settle_ms` while it has not: Claude Code runs the
/// `PreToolUse` hooks of one tool batch at once, so a push sent with the ask can be recorded a few milliseconds after the
/// ask's hook first looks (`docs/decisions/2026-12-01-ask-push-settle.md`).
fn pushed_this_turn(store: &Store, session: &str, settle_ms: u32) -> Result<bool> {
    let deadline = Instant::now() + Duration::from_millis(u64::from(settle_ms));
    loop {
        if store.used_tool_this_turn_within(session, "PushNotification", PUSH_TURN_WINDOW_SECS)? {
            return Ok(true);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(false);
        }
        std::thread::sleep(PUSH_SETTLE_POLL.min(left));
    }
}

/// How long an identical `ask-push` deny in a session is not logged again, in seconds; no other rule is deduplicated.
pub const REPEAT_DENY_SECS: u32 = 120;

fn ask_decision(store: &Store, call: &Call<'_>, tool_input: &Value) -> Result<Decision> {
    let config = call.env.config;
    let project = call.task.and_then(|task| config.project(task.project()));
    let parsed = questions(tool_input);
    let settle_ms = if config.hooks.enforces(RuleId::AskPush) {
        config.hooks.push_settle_ms.min(PUSH_SETTLE_MS_MAX)
    } else {
        0
    };
    let push = match config.effective_push(call.task.map(Task::project)) {
        PushMode::None => Precondition::NotRequired,
        PushMode::Claude
            if store.user_prompted_within(&call.session.id, config.hooks.push_window_secs)? =>
        {
            Precondition::NotRequired
        }
        PushMode::Claude if pushed_this_turn(store, &call.session.id, settle_ms)? => {
            Precondition::Met
        }
        PushMode::Claude => Precondition::Missing,
    };
    let review_file = match project {
        Some(project) if project.review.send_file => {
            let window = config.hooks.file_window_secs;
            let sent = store.used_tool_within(&call.session.id, "SendUserFile", window)?;
            let stored = match call.session.task_id {
                Some(task) => store.path_output_within(task, window)?,
                None => false,
            };
            let pull_request = match call.session.task_id {
                Some(task) => open_pr(store, task)?.is_some(),
                None => false,
            };
            if sent || stored || pull_request {
                Precondition::Met
            } else {
                Precondition::Missing
            }
        }
        Some(_) | None => Precondition::NotRequired,
    };
    let questions: Vec<Question<'_>> = parsed
        .iter()
        .map(|(_, header, options)| Question {
            header,
            options: options.iter().map(String::as_str).collect(),
        })
        .collect();
    if is_proposals_ask(tool_input)
        && let Some(refusal) = check_proposals(store, call, &parsed)?
    {
        return Ok(refusal);
    }
    Ok(check_ask(&questions, AskFacts { push, review_file }))
}

/// The refusal of a `Proposals` ask: no round waits, it changes the options, or it is not the round's one question.
fn check_proposals(
    store: &Store,
    call: &Call<'_>,
    questions: &[(String, String, Vec<String>)],
) -> Result<Option<Decision>> {
    let Some(expected) = waiting_question(store, call.task, &call.session.id)? else {
        return Ok(Some(headwork_core::guard::ask::proposals_unstored()));
    };
    let mut asked = questions
        .iter()
        .filter(|(_, header, _)| is_proposals_header(header));
    let (Some((question, _, options)), None) = (asked.next(), asked.next()) else {
        return Ok(Some(headwork_core::guard::ask::proposals_question(
            &expected,
        )));
    };
    let options: Vec<&str> = options.iter().map(String::as_str).collect();
    if !is_ask_options(&options) {
        return Ok(Some(headwork_core::guard::ask::proposals_options()));
    }
    Ok((!is_same_question(question, &expected))
        .then(|| headwork_core::guard::ask::proposals_question(&expected)))
}

fn open_ask(store: &mut Store, call: &Call<'_>, tool_input: &Value) -> Result<()> {
    let parsed = questions(tool_input);
    let Some((question, header, options)) = parsed.first() else {
        return Ok(());
    };
    let kind = if is_review_header(header) {
        AskKind::Review
    } else {
        AskKind::Question
    };
    let question = match review_preview(store, call, kind) {
        Ok(Some(quote)) => format!("{question} {quote}"),
        Ok(None) => question.clone(),
        Err(error) => {
            note(
                store,
                call,
                &json!({ "review-preview": format!("{error:#}") }),
            )?;
            question.clone()
        }
    };
    let seat = AskSeat {
        session: &call.session.id,
        task: call.session.task_id,
        surface: call.session.host_surface.as_deref(),
    };
    let draft = AskDraft {
        kind,
        question: &question,
        options,
        header,
    };
    if let Some(error) = raise_ask(store, call.env.host, Actor::Hook, &seat, &draft)? {
        note(store, call, &json!({ "blocked-state": error }))?;
    }
    Ok(())
}

/// The session an ask is raised for: its id, its task and the pane that shows the blocked state.
pub(super) struct AskSeat<'a> {
    /// The asking session.
    pub(super) session: &'a str,
    /// Its task, none for a session without one.
    pub(super) task: Option<headwork_store::TaskId>,
    /// Its pane on the terminal host, none when it has none.
    pub(super) surface: Option<&'a str>,
}

/// What an ask says.
pub(super) struct AskDraft<'a> {
    /// What it waits on.
    pub(super) kind: AskKind,
    /// The question or prompt.
    pub(super) question: &'a str,
    /// The options, none for a free-text ask.
    pub(super) options: &'a [String],
    /// The dialog header.
    pub(super) header: &'a str,
}

/// Opens a session's ask: supersedes its own open asks, records the new one, fires `AskOpened` on the task (leniently) and
/// shows the host's blocked state on its pane. Returns the host's error text when the blocked state could not be shown.
pub(super) fn raise_ask(
    store: &mut Store,
    host: &dyn TerminalHost,
    actor: Actor,
    seat: &AskSeat<'_>,
    draft: &AskDraft<'_>,
) -> Result<Option<String>> {
    store.supersede_session_asks(
        seat.session,
        actor,
        headwork_store::SupersedeReason::SessionAskedAgain,
    )?;
    store.open_ask(
        &NewAsk {
            task_id: seat.task,
            session_id: Some(seat.session.to_owned()),
            kind: draft.kind,
            question: draft.question.to_owned(),
            options: draft.options.to_vec(),
            header: Some(draft.header.to_owned()),
        },
        actor,
    )?;
    if let Some(task) = seat.task {
        lenient(store.transition(task, &Trigger::AskOpened, actor))?;
    }
    let Some(surface) = seat.surface else {
        return Ok(None);
    };
    let choices: Vec<Choice> = draft
        .options
        .iter()
        .zip(1..)
        .map(|(label, key)| Choice {
            id: format!("option-{key}"),
            label: label.clone(),
            key: key.to_string(),
        })
        .collect();
    Ok(host
        .show_blocked(&SurfaceId(surface.to_owned()), draft.question, &choices)
        .err()
        .map(|error| error.to_string()))
}

/// The newest open pull request recorded for the task.
fn open_pr(
    store: &Store,
    task: headwork_store::TaskId,
) -> Result<Option<headwork_store::RecordedPr>> {
    Ok(store
        .recorded_prs(task)?
        .into_iter()
        .rfind(|pr| pr.state == "open"))
}

/// For a `Merge` ask of a task linked to a backlog item, attaches the file the session sent last as a preview output of the
/// item and returns the words that quote its id in the ask; with no file sent, an open recorded pull request becomes a
/// `link` output of the item and the words quote its number. `None` when the ask is not a review, the task has no single
/// item, or there is neither a file sent within the file window nor an open pull request.
fn review_preview(store: &mut Store, call: &Call<'_>, kind: AskKind) -> Result<Option<String>> {
    let Some(task) = call.task.filter(|_| kind == AskKind::Review) else {
        return Ok(None);
    };
    let Some(sent) =
        store.latest_sent_path(&call.session.id, call.env.config.hooks.file_window_secs)?
    else {
        let Some(pr) = open_pr(store, task.id)? else {
            return Ok(None);
        };
        super::outputs::attach_pr_preview(store, &call.env.ops_env(), task, &pr)?;
        return Ok(Some(format!("(preview: PR #{})", pr.number)));
    };
    let attached = super::outputs::attach_review_preview(store, &call.env.ops_env(), task, &sent)?;
    Ok(attached.map(|output| {
        format!(
            "(preview: output #{} on item #{})",
            output.id, output.item_id
        )
    }))
}

/// A worker that now waits on the user and runs nothing else stops counting toward the In progress limit, and a queued task may start.
fn free_session_while_asking(store: &mut Store, call: &Call<'_>) -> Result<()> {
    let Some(task) = call.task else {
        return Ok(());
    };
    let candidate = super::waiting::Candidate {
        session: &call.session.id,
        task: task.id,
        claude_pid: None,
    };
    let probe = call.env.slots;
    if super::waiting::check(store, candidate, &|| probe.processes(), Actor::Hook)? {
        super::waiting::pump_if_queued(store, probe, task.id)?;
    }
    Ok(())
}

/// The longest message summary a `tool-used` event keeps, in characters.
const SUMMARY_CHARS: usize = 120;
/// The longest message address a `tool-used` event keeps, in characters.
const ADDRESS_CHARS: usize = 120;

/// The `tool-used` event's data: the tool, and for `SendMessage` the address in the tool input `PostToolUse` receives
/// and the sender's short summary (never the message body), kept by [`kept_text`].
fn tool_used(tool: &str, input: Option<&Value>) -> Value {
    if tool == "SendUserFile" {
        return json!({ "tool": tool, "paths": sent_paths(input) });
    }
    if tool != "SendMessage" {
        return json!({ "tool": tool });
    }
    let field = |name: &str| {
        input
            .and_then(|input| input.get(name))
            .and_then(Value::as_str)
    };
    json!({
        "tool": tool,
        "to": field("to").and_then(|to| kept_text(to, ADDRESS_CHARS)),
        "summary": field("summary").and_then(|summary| kept_text(summary, SUMMARY_CHARS)),
    })
}

/// The input fields `SendUserFile` may name a file in: a path, or a list of paths or of objects holding one.
const FILE_KEYS: [&str; 6] = ["file_path", "path", "file", "file_paths", "paths", "files"];

/// The most file paths a `SendUserFile` event keeps, and the longest path kept, in characters.
const MAX_SENT_PATHS: usize = 8;
const MAX_SENT_PATH_CHARS: usize = 512;

/// The file paths in a `SendUserFile` tool input, in order, at most [`MAX_SENT_PATHS`] of at most
/// [`MAX_SENT_PATH_CHARS`] characters each.
fn sent_paths(input: Option<&Value>) -> Vec<String> {
    let mut paths = Vec::new();
    for key in FILE_KEYS {
        match input.and_then(|input| input.get(key)) {
            Some(Value::String(path)) => paths.push(path.as_str()),
            Some(Value::Array(items)) => paths.extend(items.iter().filter_map(|item| {
                item.as_str().or_else(|| {
                    FILE_KEYS
                        .iter()
                        .find_map(|key| item.get(key).and_then(Value::as_str))
                })
            })),
            Some(_) | None => {}
        }
    }
    paths
        .into_iter()
        .filter_map(|path| kept_text(path, MAX_SENT_PATH_CHARS))
        .take(MAX_SENT_PATHS)
        .collect()
}

/// The event a worker's `PreToolUse` leaves for a Bash line with `git worktree add`: the folders the line aims at that
/// do not exist yet. Only those can be taken as made by the line that follows.
const EVENT_WORKTREE_PENDING: &str = "worktree-add-pending";

/// The Bash line of a worker's call when it mentions a worktree.
fn worktree_command<'a>(call: &'a Call<'_>, tool: &str) -> Option<&'a str> {
    if tool != "Bash" || call.session.role != Role::Worker {
        return None;
    }
    call.input
        .get("tool_input")
        .and_then(|input| input.get("command"))
        .and_then(Value::as_str)
        .filter(|command| command.contains("worktree"))
}

fn places_of(call: &Call<'_>) -> Places {
    Places {
        home: Some(slashed(&call.env.home.expand("~"))),
        temp: Some(slashed(call.env.temp)),
    }
}

/// Notes, before a worker's Bash line runs, the folders its `git worktree add` commands aim at that do not exist yet.
fn note_pending_worktree_adds(store: &Store, call: &Call<'_>, tool: &str) -> Result<()> {
    let Some(command) = worktree_command(call, tool) else {
        return Ok(());
    };
    let dirs: Vec<String> =
        headwork_core::guard::worktree_adds(command, &call.cwd(), &places_of(call))
            .into_iter()
            .map(|added| added.dir)
            .filter(|dir| !Path::new(dir).exists())
            .collect();
    store.append_event(
        Actor::Hook,
        call.session.task_id,
        Some(&call.session.id),
        EVENT_WORKTREE_PENDING,
        &json!({ "dirs": dirs }),
    )?;
    Ok(())
}

/// Records the worktrees a worker's Bash call made with `git worktree add` as helper worktrees of its task, so the
/// guard counts them as its own and the close removes them. Each is logged `helper-worktree-recorded` by the store.
fn record_self_made_worktrees(store: &mut Store, call: &Call<'_>, tool: &str) -> Result<()> {
    let (Some(task), Some(command)) = (call.task, worktree_command(call, tool)) else {
        return Ok(());
    };
    let pending: Vec<String> = store
        .session_event(&call.session.id, EVENT_WORKTREE_PENDING)?
        .as_ref()
        .and_then(|data| data.get("dirs"))
        .and_then(Value::as_array)
        .map(|dirs| {
            dirs.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let env = call.env;
    let made = super::helpers::record_self_made(
        store,
        &env.ops_env(),
        task,
        &call.cwd(),
        &places_of(call),
        command,
        &pending,
    );
    for (dir, error) in made.failed {
        note(
            store,
            call,
            &json!({ "self-made-worktree": dir, "error": error }),
        )?;
    }
    Ok(())
}

/// Records the user's reply to a `Proposals` ask the session just got answered.
fn record_proposals(store: &mut Store, call: &Call<'_>, response: &Value) -> Result<()> {
    super::proposals::record(
        store,
        &call.env.ops_env(),
        (call.task, &call.session.id),
        call.input.get("tool_input").unwrap_or(&Value::Null),
        response,
    )
}

/// The subagent a `SendMessage` set running again: the one it says it resumed, else the one its `to` names, when an
/// earlier background start of the session carries that id.
fn resumed_subagent(store: &Store, call: &Call<'_>) -> Result<Option<String>> {
    let response = call.input.get("tool_response");
    if response.and_then(|response| response.get("success")) == Some(&Value::Bool(false)) {
        return Ok(None);
    }
    let id = response
        .and_then(|response| response.get("resumedAgentId"))
        .or_else(|| {
            call.input
                .get("tool_input")
                .and_then(|input| input.get("to"))
        })
        .and_then(Value::as_str)
        .map(headwork_core::names::bare_address);
    let Some(id) = id else {
        return Ok(None);
    };
    Ok(store
        .started_background(&call.session.id, id)?
        .then(|| id.to_owned()))
}

/// Records a call that starts background work, with the id it runs under, or one that stops background work by its id
/// (`TaskStop`); whether it was one of them.
fn record_background(store: &Store, call: &Call<'_>, tool: &str) -> Result<bool> {
    if starts_background_work(tool, call) {
        store.append_event(
            Actor::Hook,
            call.session.task_id,
            Some(&call.session.id),
            EVENT_TOOL,
            &json!({
                "tool": tool,
                "background": true,
                "key": background_key(call.input.get("tool_response")),
                "label": call.text_of_input("description"),
            }),
        )?;
        return Ok(true);
    }
    if tool == "SendMessage"
        && let Some(id) = resumed_subagent(store, call)?
    {
        let mut data = tool_used(tool, call.input.get("tool_input"));
        if let Some(fields) = data.as_object_mut() {
            fields.insert("background".to_owned(), Value::Bool(true));
            fields.insert("key".to_owned(), Value::String(id));
            fields.insert("label".to_owned(), json!(call.text_of_input("summary")));
        }
        store.append_event(
            Actor::Hook,
            call.session.task_id,
            Some(&call.session.id),
            EVENT_TOOL,
            &data,
        )?;
        return Ok(true);
    }
    if STOP_TOOLS.contains(&tool) {
        let stopped = call
            .input
            .get("tool_input")
            .and_then(|input| input.get("task_id").or_else(|| input.get("shell_id")))
            .and_then(Value::as_str);
        store.append_event(
            Actor::Hook,
            call.session.task_id,
            Some(&call.session.id),
            EVENT_TOOL,
            &json!({ "tool": tool, "stopped": stopped }),
        )?;
        return Ok(true);
    }
    Ok(false)
}

/// Records the Markdown or text file a task's `Write` or `Edit` just changed, when it lies in a scratchpad below the temp
/// folder, so `item_output_add` may read it by its path; whether the call was one of those tools. A failure is only noted.
fn record_scratch_text(store: &Store, call: &Call<'_>, tool: &str) -> Result<bool> {
    if !matches!(tool, "Write" | "Edit" | "MultiEdit") {
        return Ok(false);
    }
    let written = call
        .text_of_input("file_path")
        .and_then(|path| super::outputs::scratch_text(call.env.temp, path));
    if let (Some(task), Some(path)) = (call.task, written)
        && let Err(error) = store.record_scratch_text(Actor::Hook, task.id, &call.session.id, &path)
    {
        note(store, call, &json!({ "scratch-text": error.to_string() }))?;
    }
    Ok(true)
}

fn post_tool(store: &mut Store, call: &Call<'_>) -> Result<HookReply> {
    let tool = call.text("tool_name").unwrap_or_default();
    if let Err(error) = record_self_made_worktrees(store, call, tool) {
        note(
            store,
            call,
            &json!({ "self-made-worktree": error.to_string() }),
        )?;
    }
    if record_scratch_text(store, call, tool)? || record_background(store, call, tool)? {
        return Ok(HookReply::default());
    }
    if !TRACKED_TOOLS.contains(&tool) {
        return Ok(HookReply::default());
    }
    store.append_event(
        Actor::Hook,
        call.session.task_id,
        Some(&call.session.id),
        EVENT_TOOL,
        &tool_used(tool, call.input.get("tool_input")),
    )?;
    let mut loop_told = None;
    if tool == "AskUserQuestion" {
        let response = call
            .input
            .get("tool_response")
            .cloned()
            .unwrap_or(Value::Null);
        let answer = response
            .get("answers")
            .cloned()
            .unwrap_or_else(|| response.clone());
        let answer = answer
            .as_str()
            .map_or_else(|| answer.to_string(), str::to_owned);
        if let Some(ask) = store.open_ask_of(&call.session.id)? {
            store.answer_ask(ask, &answer, Actor::Hook)?;
        }
        if let Some(task) = call.task {
            lenient(store.transition(task.id, &Trigger::AskAnswered, Actor::Hook))?;
            let empty = Value::Null;
            let asked = call.input.get("tool_input").unwrap_or(&empty);
            for pattern in allowed_patterns(call.env.config, asked, &response) {
                store.allow_user_only(task.id, &call.session.id, &pattern, Actor::Hook)?;
            }
            if allows_fable(asked, &response) {
                store.allow_fable(task.id, &call.session.id, Actor::Hook)?;
            }
            if task.kind == EXPLORE_KIND {
                super::explore::record_backlog_picks(
                    store,
                    task,
                    &call.session.id,
                    asked,
                    &response,
                )?;
                super::analysis::record_grill(
                    store,
                    &call.env.ops_env(),
                    task,
                    &call.session.id,
                    asked,
                    &response,
                )?;
            }
            loop_told = super::loop_cycle::record_answers(
                store,
                &call.session.id,
                task,
                &answered(asked, &response),
            )?;
            if close_kept(asked, &response) {
                store.append_event(
                    Actor::Hook,
                    Some(task.id),
                    Some(&call.session.id),
                    EVENT_CLOSE_KEPT,
                    &json!({}),
                )?;
            }
            if close_go(asked, &response) {
                store.append_event(
                    Actor::Hook,
                    Some(task.id),
                    Some(&call.session.id),
                    EVENT_CLOSE_GO,
                    &json!({}),
                )?;
            }
        }
        record_proposals(store, call, &response)?;
        if let Some(surface) = &call.session.host_surface
            && let Err(error) = call.env.host.clear_blocked(&SurfaceId(surface.clone()))
        {
            note(store, call, &json!({ "blocked-state": error.to_string() }))?;
        }
    }
    Ok(loop_told.map_or_else(HookReply::default, |text| {
        HookReply::context(HookEvent::PostToolUse, &text)
    }))
}

/// The questions of an ask that got an answer.
fn answered(asked: &Value, response: &Value) -> Vec<super::loop_cycle::Answered> {
    let answers = response.get("answers");
    questions(asked)
        .into_iter()
        .filter_map(|(question, header, options)| {
            let answer = answers?.get(&question)?.as_str()?.to_owned();
            Some(super::loop_cycle::Answered {
                question,
                header,
                options,
                answer,
            })
        })
        .collect()
}

/// What a background `Agent` call's response holds: its status, or the text the harness shows the model.
const ASYNC_AGENT_MARKS: &[&str] = &["async_launched", "Async agent launched"];

/// Whether the call just started work that runs on and notifies the session when it ends: a `Bash` with
/// `run_in_background`, a `Monitor`, a `Workflow`, or an `Agent` the model or the harness runs in the background. A
/// `SendMessage` that resumes a subagent is [`resumed_subagent`]'s.
fn starts_background_work(tool: &str, call: &Call<'_>) -> bool {
    let requested = call
        .input
        .get("tool_input")
        .and_then(|input| input.get("run_in_background"))
        .and_then(Value::as_bool)
        .unwrap_or_default();
    match tool {
        "Bash" => requested || moved_to_background(call.input.get("tool_response")),
        "Monitor" | "Workflow" => true,
        "Agent" | "Task" => {
            requested
                || call.input.get("tool_response").is_some_and(|response| {
                    let text = response.to_string();
                    ASYNC_AGENT_MARKS.iter().any(|mark| text.contains(mark))
                })
        }
        _ => false,
    }
}

/// Whether a `Bash` response says the command runs on in the background: one that outlived its timeout and that Claude
/// Code moved there carries the id of its background task, as a requested background run does.
fn moved_to_background(response: Option<&Value>) -> bool {
    response
        .and_then(|response| response.get(BACKGROUND_TASK_ID))
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty())
}

/// The field of a `Bash` response that names the background task it became.
const BACKGROUND_TASK_ID: &str = "backgroundTaskId";

/// The fields of a tool response that name the background work it started, as its notification's `<task-id>` names it
/// again: a `Bash`'s background task, a `Monitor`'s task, a background `Agent`.
const BACKGROUND_KEYS: [&str; 3] = [BACKGROUND_TASK_ID, "taskId", "agentId"];

/// The tools that end background work by its id: `TaskStop`, and `KillShell`, its older name.
const STOP_TOOLS: [&str; 2] = ["TaskStop", "KillShell"];

/// The id of the background work a tool response started, when it names one.
fn background_key(response: Option<&Value>) -> Option<&str> {
    let response = response?;
    BACKGROUND_KEYS
        .iter()
        .filter_map(|key| response.get(*key).and_then(Value::as_str))
        .find(|id| !id.is_empty())
}

/// The event an answered `Close` ask records: the user's go to close the task (`[leads] ask_before_close`; for a worker it
/// lets the close leave an open pull request open).
pub const EVENT_CLOSE_GO: &str = "close-go";

/// The event of a `Close` ask the user answered "keep it open".
pub const EVENT_CLOSE_KEPT: &str = "close-kept";

fn close_kept(asked: &Value, response: &Value) -> bool {
    let answers = response.get("answers");
    questions(asked)
        .into_iter()
        .filter(|(_, header, _)| header.trim().eq_ignore_ascii_case(CLOSE_HEADER))
        .any(|(question, _, _)| {
            answers
                .and_then(|answers| answers.get(question))
                .and_then(Value::as_str)
                .is_some_and(|answer| answer.trim_start().to_lowercase().starts_with("keep"))
        })
}

/// Whether an answered ask gives the go to close: a question headed `Close` whose chosen answer starts with `Close`.
fn close_go(asked: &Value, response: &Value) -> bool {
    let answers = response.get("answers");
    questions(asked)
        .into_iter()
        .filter(|(_, header, _)| header.trim().eq_ignore_ascii_case(CLOSE_HEADER))
        .any(|(question, _, _)| {
            answers
                .and_then(|answers| answers.get(question))
                .and_then(Value::as_str)
                .is_some_and(|answer| answer.trim_start().to_lowercase().starts_with("close"))
        })
}

/// The questions headed `Allow` whose chosen answer starts with `Allow`.
fn allow_granted(asked: &Value, response: &Value) -> Vec<String> {
    let answers = response.get("answers");
    questions(asked)
        .into_iter()
        .filter(|(_, header, _)| header.trim().eq_ignore_ascii_case(ALLOW_HEADER))
        .filter(|(question, _, _)| {
            answers
                .and_then(|answers| answers.get(question))
                .and_then(Value::as_str)
                .is_some_and(|answer| answer.trim_start().to_lowercase().starts_with("allow"))
        })
        .map(|(question, _, _)| question)
        .collect()
}

/// The text between the backticks of a question.
fn backticked(question: &str) -> impl Iterator<Item = &str> {
    question.split('`').skip(1).step_by(2)
}

/// Whether an answered `Allow` ask opens Fable: a granted question that names `Fable`, alone, in backticks.
fn allows_fable(asked: &Value, response: &Value) -> bool {
    allow_granted(asked, response).iter().any(|question| {
        backticked(question).any(|quoted| quoted.trim().eq_ignore_ascii_case("fable"))
    })
}

/// The user-only patterns an answered `Allow` ask grants: for each question headed `Allow` whose chosen answer starts
/// with `Allow`, the patterns ([`Config::all_allowable`]) that a command in backticks in the question runs. A form
/// any session may run (`user_only_except`, `--help`, `--dry-run`) grants nothing.
fn allowed_patterns(config: &Config, asked: &Value, response: &Value) -> Vec<String> {
    let user_only = config.all_allowable();
    let except = config.all_user_only_except();
    let reserved = Reserved {
        patterns: &user_only,
        except: &except,
    };
    let mut allowed: Vec<String> = allow_granted(asked, response)
        .iter()
        .flat_map(|question| {
            backticked(question)
                .flat_map(|quoted| reserved.named_in(quoted))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect();
    allowed.sort();
    allowed.dedup();
    allowed
}

/// What a task waits on with nothing to wake it: each open recorded pull request (newest first), the open review it
/// leads that is running or re-checking, its running job.
struct Waited {
    prs: Vec<headwork_store::RecordedPr>,
    merged: bool,
    review: Option<i64>,
    job: Option<i64>,
    merges: Option<bool>,
}

impl Waited {
    fn of(store: &Store, task: &Task, config: &Config) -> Result<Self> {
        let recorded = store.recorded_prs(task.id)?;
        let merged = recorded
            .iter()
            .any(|pr| pr.state == PullState::Merged.as_str());
        let prs = recorded
            .into_iter()
            .rev()
            .filter(|pr| pr.state == PullState::Open.as_str())
            .collect();
        let open = store
            .open_review(task.id)?
            .filter(|review| review.task_id == task.id);
        let review = open
            .as_ref()
            .filter(|review| matches!(review.state, ReviewState::Running | ReviewState::Rechecking))
            .map(|review| review.id);
        Ok(Self {
            prs,
            merged,
            review,
            job: super::jobs::running_job_id(store, task.id)?,
            merges: config.project(task.project()).map(|project| {
                open.is_none()
                    && task.merge == MergeMode::Auto
                    && matches!(project.deliver, Delivery::Pr)
            }),
        })
    }

    fn targets(&self) -> Vec<WaitTarget<'_>> {
        self.prs
            .iter()
            .map(|pr| WaitTarget::Pr {
                number: pr.number,
                url: &pr.url,
                merges: self.merges,
            })
            .chain(self.review.map(WaitTarget::Review))
            .chain(self.job.map(WaitTarget::Job))
            .collect()
    }
}

/// What [`unwatched_wait`] settles about the task's pull requests and waits.
#[derive(Debug, Default)]
struct Unwatched<'a> {
    /// A pull request of the task is merged.
    merged_pr: bool,
    /// The first thing the task waits on that no live wait watches.
    waiting_on: Option<WaitTarget<'a>>,
    /// The pull requests the git host says merged while the store still has them open.
    host_merged: Vec<i64>,
}

/// Whether a pull request of the task is merged, and the first thing the task waits on that no live wait watches.
fn unwatched_wait<'a>(
    call: &Call<'_>,
    waited: Option<&'a Waited>,
    waited_on: &[WaitedOn],
) -> Unwatched<'a> {
    let mut host_merged = Vec::new();
    let mut targets = waited.map(Waited::targets).unwrap_or_default();
    let mut merged_pr = waited.is_some_and(|waited| waited.merged)
        || call
            .task
            .is_some_and(|task| task.state == TaskState::Merged);
    let waiting_on = loop {
        let Some(target) = first_unwatched(&targets, waited_on) else {
            break None;
        };
        match target {
            WaitTarget::Pr { url, number, .. } if call.env.git.pr_merged(url) == Ok(true) => {
                merged_pr = true;
                host_merged.push(number);
                targets.retain(|other| *other != target);
            }
            WaitTarget::Pr { .. } | WaitTarget::Review(_) | WaitTarget::Job(_) => {
                break Some(target);
            }
        }
    };
    Unwatched {
        merged_pr,
        waiting_on,
        host_merged,
    }
}

/// The checked close of the `done` tool for a worker that reported `done` and stops; the refusal's text when it refuses.
fn close_after_done(store: &mut Store, call: &Call<'_>, facts: &StopFacts<'_>) -> Option<String> {
    let task = call.task?;
    if !closes_on_stop(facts) || call.env.home.is_sandbox() {
        return None;
    }
    let env = call.env.ops_env();
    super::close::begin_own_close(store, &env, call.env.prs, task.id)
        .err()
        .map(|error| format!("{error:#}"))
}

/// The stopping session's facts as the tick stage `quiet` reads them, with no shell of its `claude` yet; the default for a
/// session without a task. A review part, which the gate does not hold as unfinished, gets only what holds back the close
/// of a task that reported `done`: its job, its background work and a part that will wake it.
fn facts_of_stop(store: &Store, call: &Call<'_>, host_merged: &[i64]) -> Result<StuckFacts> {
    let Some(task) = call.task else {
        return Ok(StuckFacts::default());
    };
    let busy = super::waiting::stored_busy_facts(store, task.id, &call.session.id)?;
    let seen = super::cause::Seen {
        busy,
        background_wait: busy.background_work,
        host_merged,
    };
    let facts = super::cause::stuck_facts(store, task, &call.session.id, seen, &|| {
        call.env.slots.processes()
    })?;
    if task.kind != REVIEW_KIND {
        return Ok(facts);
    }
    Ok(StuckFacts {
        own_job: facts.own_job,
        background_wait: facts.background_wait,
        live_part: facts.live_part,
        ..StuckFacts::default()
    })
}

/// Whether `claude` runs a shell for the session, read from the process tree only when the stop would otherwise be
/// refused as unfinished: the probe `waiting::busy_facts` makes. A `claude` that cannot be found runs none here,
/// so a probe that fails costs at most [`headwork_core::guard::stop::MAX_BLOCKS`] refusals, never a silent stop.
fn runs_shell_if_stopping(call: &Call<'_>, facts: &StopFacts<'_>) -> bool {
    if !stops_unfinished(facts) {
        return false;
    }
    super::waiting::claude_runs_shell(&call.env.slots.processes(), None) == Some(true)
}

/// Whether the stopping session is a reviewer lead with work left on its review; a failed read counts as none.
fn reviewer_busy(store: &Store, call: &Call<'_>) -> bool {
    let Some(task) = call.task.filter(|task| task.kind == REVIEW_KIND) else {
        return false;
    };
    let env = call.env.ops_env();
    super::review_loop::reviewer_busy(store, &env, task).unwrap_or(false)
}

fn stop(store: &mut Store, call: &Call<'_>) -> Result<HookReply> {
    let turn = store.turn_so_far(&call.session.id)?;
    let transcript_message = if call.text("last_assistant_message").is_none() {
        call.text("transcript_path")
            .and_then(|path| last_assistant_text(Path::new(path)))
    } else {
        None
    };
    let last_message = call
        .text("last_assistant_message")
        .or(transcript_message.as_deref());
    let live_waits: Vec<_> = match call.task {
        Some(task) => store
            .live_wait_records(task.id)?
            .into_iter()
            .filter(|wait| super::session_procs::runs(call.env.home, &wait.pid))
            .collect(),
        None => Vec::new(),
    };
    let waited_on: Vec<WaitedOn> = live_waits
        .iter()
        .filter_map(|wait| wait.waits_on.clone())
        .collect();
    let waited = match call.task {
        Some(task) if task.kind != REVIEW_KIND => Some(Waited::of(store, task, call.env.config)?),
        Some(_) | None => None,
    };
    let Unwatched {
        merged_pr,
        waiting_on,
        host_merged,
    } = unwatched_wait(call, waited.as_ref(), &waited_on);
    let (fresh, unanswered) = match call.task {
        Some(task) if takes_comments(task.state, &task.kind) => (
            store.new_pr_comments(task.id)?,
            store.unanswered_pr_comments(task.id)?.len(),
        ),
        Some(_) | None => (Vec::new(), 0),
    };
    let listed = (!fresh.is_empty()).then(|| super::pr_comments::describe(&fresh));
    let stuck = facts_of_stop(store, call, &host_merged)?;
    let cause = StuckCause::of(&stuck);
    let facts = StopFacts {
        role: call.session.role,
        task: call.task.map(|task| task.state),
        blocked_in_row: turn.stops_denied,
        asked: turn.asked,
        reported: turn.reported,
        reported_done: turn.reported_done,
        close_refusal: None,
        ask_open: store.ask_open(&call.session.id, call.session.task_id)?,
        keep: call.task.is_some_and(|task| task.keep),
        review_part: call.task.is_some_and(|task| task.kind == REVIEW_KIND),
        cause: &cause,
        live_part: stuck.live_part,
        merge: call.task.map_or(MergeMode::Auto, |task| task.merge),
        background_live: turn.background,
        stalled_part: stuck.stalled_part.as_ref(),
        reviewer_busy: reviewer_busy(store, call),
        merged_pr,
        waiting_on,
        wait_running: !live_waits.is_empty(),
        new_comments: listed.as_deref(),
        unanswered_comments: u32::try_from(unanswered).unwrap_or(u32::MAX),
        last_message,
    };
    let shell = runs_shell_if_stopping(call, &facts);
    let with_shell = shell.then(|| {
        StuckCause::of(&StuckFacts {
            background_wait: true,
            ..stuck.clone()
        })
    });
    let facts = StopFacts {
        background_live: facts.background_live || shell,
        cause: with_shell.as_ref().unwrap_or(&cause),
        ..facts
    };
    let refusal = close_after_done(store, call, &facts);
    let facts = StopFacts {
        close_refusal: refusal.as_deref(),
        ..facts
    };
    let decision = check_stop(&facts);
    let delivers = decision
        .verdict()
        .is_some_and(|verdict| verdict.rule == RuleId::StopPrComment);
    let tail = last_message.map(|message| tail_chars(message, 200));
    let reply = decide(store, call, HookEvent::Stop, "", tail.as_deref(), &decision)?;
    if delivers && reply.refused {
        store.mark_pr_comments_delivered(
            &fresh,
            DeliveredVia::Stop,
            Some(&call.session.id),
            Actor::Hook,
        )?;
    }
    Ok(reply)
}

/// The `SessionEnd` reasons after which `claude` keeps running with a new conversation: `/clear` and `/resume`.
const CONVERSATION_SWITCH: [&str; 2] = ["clear", "resume"];

fn session_end(store: &mut Store, call: &Call<'_>) -> Result<HookReply> {
    let reason = call.text("reason");
    store.append_event(
        Actor::Hook,
        call.session.task_id,
        Some(&call.session.id),
        headwork_store::EVENT_SESSION_END,
        &json!({ "reason": reason }),
    )?;
    if reason.is_some_and(|reason| CONVERSATION_SWITCH.contains(&reason)) {
        return Ok(HookReply::default());
    }
    store.set_session_state(&call.session.id, SessionState::Ended, Actor::Hook)?;
    let Some(task) = call.task else {
        return Ok(HookReply::default());
    };
    let Some(session) = store.session_of(task.id)? else {
        return Ok(HookReply::default());
    };
    if session.id != call.session.id {
        return Ok(HookReply::default());
    }
    let env = call.env.ops_env();
    lost::mark(store, &env, task.id, &session, LostCause::SessionEnded)?;
    Ok(HookReply::default())
}

/// Logs a `heavy-rewritten` event and answers with the tool input whose command is replaced, and no permission decision, so
/// Claude Code checks the new command against the user's permission rules.
fn rewritten(
    store: &Store,
    call: &Call<'_>,
    tool: &str,
    tool_input: &Value,
    rewrite: &Rewrite,
) -> Result<HookReply> {
    store.append_event(
        Actor::Hook,
        call.session.task_id,
        Some(&call.session.id),
        EVENT_HEAVY_REWRITTEN,
        &json!({
            "hook": HookEvent::PreToolUse.claude_name(),
            "tool": tool,
            "rule": rewrite.rule,
            "old": tool_input.get("command"),
            "new": rewrite.command,
            "cwd": call.cwd(),
        }),
    )?;
    let mut updated = tool_input.clone();
    if let Some(fields) = updated.as_object_mut() {
        fields.insert("command".to_owned(), Value::String(rewrite.command.clone()));
    }
    let body = json!({
        "hookSpecificOutput": { "hookEventName": HookEvent::PreToolUse.claude_name(), "updatedInput": updated }
    });
    Ok(HookReply {
        stdout: Some(body.to_string()),
        ..HookReply::default()
    })
}

/// A rule's deny of one call, as the event log keeps it and the model reads it.
struct Denied<'a> {
    verdict: &'a Verdict,
    enforced: bool,
    event: HookEvent,
    tool: &'a str,
    input: Option<&'a str>,
    cwd: &'a str,
}

impl Denied<'_> {
    fn log(
        &self,
        store: &Store,
        task: Option<headwork_store::TaskId>,
        session: &str,
    ) -> Result<()> {
        let event = if self.enforced {
            EVENT_DENY
        } else {
            EVENT_WOULD_DENY
        };
        store.append_event(
            Actor::Hook,
            task,
            Some(session),
            event,
            &json!({
                "hook": self.event.claude_name(),
                "tool": self.tool,
                "rule": self.verdict.rule,
                "reason": self.verdict.reason,
                "input": self.input,
                "cwd": self.cwd,
            }),
        )?;
        Ok(())
    }

    fn text(&self) -> String {
        format!(
            "headwork rule {}: {}",
            self.verdict.rule, self.verdict.reason
        )
    }
}

/// A program an MCP tool starts or records for a worker.
#[derive(Debug, Clone, Copy)]
pub(super) struct ProgramStart<'a> {
    /// The MCP tool.
    pub(super) tool: &'a str,
    /// The program and its arguments.
    pub(super) argv: &'a [String],
    /// The folder it runs in.
    pub(super) cwd: &'a Path,
}

/// Holds a program an MCP tool would start to the rules of the worker's Bash line, and logs a deny as the hook does. A heavy
/// command passes as it is: a job may run without a gate.
///
/// # Errors
///
/// Fails with the rule and its reason when an enforced rule refuses the program, or when the store fails.
pub(super) fn check_program(
    store: &Store,
    env: &HookEnv<'_>,
    session: &str,
    task: &Task,
    start: ProgramStart<'_>,
) -> Result<()> {
    let line = quoted_line(start.argv);
    let cwd = slashed(start.cwd);
    let mut scope = scope_for(store, env, Role::Worker, Some(task), &cwd, Some(&line))?;
    release_facts(&mut scope, store, env, &line)?;
    let decision = check_tool(&scope, &ToolCall::Bash { command: &line });
    let Some(verdict) = decision.verdict() else {
        return Ok(());
    };
    let input = tail_chars(&line, 300);
    let denied = Denied {
        verdict,
        enforced: env.config.hooks.enforces(verdict.rule),
        event: HookEvent::PreToolUse,
        tool: start.tool,
        input: Some(&input),
        cwd: &cwd,
    };
    denied.log(store, Some(task.id), session)?;
    anyhow::ensure!(!denied.enforced, "{}", denied.text());
    Ok(())
}

/// Logs a deny and turns it into the reply: blocking when enforced, silent in shadow mode.
fn decide(
    store: &Store,
    call: &Call<'_>,
    event: HookEvent,
    tool: &str,
    input: Option<&str>,
    decision: &Decision,
) -> Result<HookReply> {
    let Some(verdict) = decision.verdict() else {
        return Ok(HookReply::default());
    };
    let repeat = verdict.rule == RuleId::AskPush
        && store.denied_within(
            &call.session.id,
            verdict.rule.as_str(),
            input,
            REPEAT_DENY_SECS,
        )?;
    let denied = Denied {
        verdict,
        enforced: call.env.config.hooks.enforces(verdict.rule),
        event,
        tool,
        input,
        cwd: &call.cwd(),
    };
    if !repeat {
        denied.log(store, call.session.task_id, &call.session.id)?;
    }
    if !denied.enforced {
        return Ok(HookReply::default());
    }
    let text = denied.text();
    if event == HookEvent::Stop && continues_on_context(call) {
        return Ok(HookReply {
            refused: true,
            ..HookReply::context(event, &text)
        });
    }
    Ok(HookReply {
        stdout: None,
        stderr: Some(text),
        exit: 2,
        refused: true,
    })
}

/// Whether the running Claude Code is known to continue the turn on a `Stop` hook's `additionalContext`.
fn continues_on_context(call: &Call<'_>) -> bool {
    call.text("transcript_path")
        .and_then(|path| claude_version(Path::new(path)))
        .is_some_and(|version| version >= STOP_CONTEXT_SINCE)
}

fn summary(tool: &str, input: &Value) -> Option<String> {
    let text = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .map(|value| tail_chars(value, 300))
    };
    match tool {
        "Bash" | "PowerShell" | "Monitor" => text("command"),
        "Edit" | "Write" | "MultiEdit" => text("file_path"),
        "NotebookEdit" => text("notebook_path"),
        "Skill" => text("skill"),
        "Agent" | "Task" => text("model"),
        "AskUserQuestion" => input
            .get("questions")
            .map(|questions| tail_chars(&questions.to_string(), 300)),
        _ => None,
    }
}

fn tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    text.chars().skip(count - max).collect()
}

fn note(store: &Store, call: &Call<'_>, data: &Value) -> Result<()> {
    store.append_event(
        Actor::Hook,
        call.session.task_id,
        Some(&call.session.id),
        "note",
        data,
    )?;
    Ok(())
}

fn lenient<T>(result: Result<T, StoreError>) -> Result<()> {
    match result {
        Ok(_) | Err(StoreError::Refused { .. }) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// The text of the last assistant message in a transcript, read from its last 256 KiB.
#[must_use]
pub fn last_assistant_text(path: &Path) -> Option<String> {
    transcript_tail(path)?.lines().rev().find_map(|line| {
        let entry: Value = serde_json::from_str(line).ok()?;
        if entry.get("type").and_then(Value::as_str) != Some("assistant") {
            return None;
        }
        let content = entry.get("message")?.get("content")?.as_array()?;
        let texts: Vec<&str> = content
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect();
        (!texts.is_empty()).then(|| texts.join("\n"))
    })
}

/// The Claude Code version that wrote the newest versioned line of a transcript.
fn claude_version(path: &Path) -> Option<(u32, u32, u32)> {
    let text = transcript_tail(path)?;
    let version = text.lines().rev().find_map(|line| {
        let entry: Value = serde_json::from_str(line).ok()?;
        entry.get("version")?.as_str().map(str::to_owned)
    })?;
    let mut parts = version.split('.').map(|part| part.parse().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

/// The last 256 KiB of a transcript.
fn transcript_tail(path: &Path) -> Option<String> {
    const TAIL: u64 = 256 * 1024;
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(TAIL)))
        .ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads a hook's input from the event JSON, tolerating an empty stdin.
///
/// # Errors
///
/// Fails on malformed JSON.
pub fn parse_input(text: &str) -> Result<Value> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(text).context("reading the hook's JSON input")
}

#[cfg(test)]
mod program_word_tests {
    use super::names_program;

    #[test]
    fn a_program_is_named_only_as_a_word_of_its_own() {
        let cases = [
            ("git status", "git", true),
            ("cd x && git push", "git", true),
            ("bash -c \"git log\"", "git", true),
            ("echo $(gh pr list)", "gh", true),
            ("/usr/bin/git commit", "git", true),
            ("C:\\Program Files\\Git\\bin\\git.exe log", "git", true),
            ("FOO=1 gh pr view", "gh", true),
            ("cat github.md", "git", false),
            ("echo digit high through", "git", false),
            ("echo digit high through", "gh", false),
            ("ls .git/config", "git", false),
            ("cargo test", "git", false),
            ("", "gh", false),
        ];
        for (command, program, named) in cases {
            assert_eq!(
                names_program(command, program),
                named,
                "{program} in {command}"
            );
        }
    }
}
