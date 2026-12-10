//! The configuration model (design section 5): the machine's `config.toml` with its projects, and the project-local
//! `.headwork.toml` that may add to a project but never widen it.

use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::lifecycle::MergePolicy;
use crate::names::ProjectName;
use crate::vocabulary::{CloseMode, FindingId, Model, RuleId, RuleMode, Severity};

/// Placeholders a command template may use.
pub const PLACEHOLDERS: &[&str] = &["slug", "branch", "main", "worktree", "base", "out", "temp"];

/// Keys a project-local file may set.
pub const OVERLAY_KEYS: &[&str] = &["long_jobs", "user_only", "migrations"];

/// Keys a project-local file may still hold: they are ignored, as retired config keys are.
pub const RETIRED_OVERLAY_KEYS: &[&str] = &["epic_max_parallel", "epic_integration"];

/// Why a configuration is not valid.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The TOML does not parse or does not match the model.
    #[error("{origin}: {detail}")]
    Parse {
        /// Which file or text.
        origin: String,
        /// The parser's error, shown once here and not repeated as a source.
        detail: Box<toml::de::Error>,
    },
    /// A project's `done_check` names no task kind or has no command, which would switch the gate off silently.
    #[error("project `{0}`: done_check needs at least one kind and a command")]
    EmptyDoneCheck(ProjectName),
    /// A template names an unknown placeholder or leaves a brace open.
    #[error("project `{project}`, {field}: {problem}")]
    Template {
        /// The project.
        project: ProjectName,
        /// The field holding the template.
        field: String,
        /// What is wrong.
        problem: TemplateProblem,
    },
    /// A repository is not `owner/name`.
    #[error("project `{project}`: `{repo}` in allowed_repos is not `owner/name`")]
    BadRepo {
        /// The project.
        project: ProjectName,
        /// The entry.
        repo: String,
    },
    /// A project-local file sets a key it may not.
    #[error("{origin}: `{key}` may not be set in a project-local file; only {allowed} may", allowed = OVERLAY_KEYS.join(", "))]
    OverlayKey {
        /// Which file.
        origin: String,
        /// The key.
        key: String,
    },
    /// `[update]` is on but names a project that is not configured.
    #[error("update.project `{0}` is not a configured project")]
    UpdateProject(ProjectName),
    /// `[update]` is on but its project has no repository to take releases from.
    #[error("update.project `{0}` has no allowed_repos entry to take releases from")]
    UpdateRepo(ProjectName),
    /// `[tick] every_s` is outside the range a loop can keep.
    #[error("tick.every_s {0} is not between {min} and {max} seconds", min = TickConfig::MIN_EVERY_S, max = TickConfig::MAX_EVERY_S)]
    TickEvery(u32),
    /// `[tick] fast_s` is outside the range a loop can keep.
    #[error("tick.fast_s {0} is not between {min} and {max} seconds", min = TickConfig::MIN_EVERY_S, max = TickConfig::MAX_EVERY_S)]
    TickFast(u32),
}

/// What is wrong with a template.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TemplateProblem {
    /// `{name}` is not a known placeholder.
    #[error("unknown placeholder `{{{0}}}`")]
    Unknown(String),
    /// A `{` without its `}`.
    #[error("unclosed `{{`")]
    Unclosed,
}

/// The terminal multiplexer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostKind {
    /// wmux on Windows.
    Wmux,
    /// cmux on macOS.
    Cmux,
    /// Zellij on Windows or macOS.
    Zellij,
}

impl HostKind {
    /// The host of the OS this build runs on: cmux on macOS, wmux elsewhere.
    #[must_use]
    pub const fn detected() -> Self {
        if cfg!(target_os = "macos") {
            Self::Cmux
        } else {
            Self::Wmux
        }
    }

    /// The config spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wmux => "wmux",
            Self::Cmux => "cmux",
            Self::Zellij => "zellij",
        }
    }

    /// The surface a program runs in, as this host tells it through the environment: the host's surface variable, or
    /// for Zellij `<ZELLIJ_SESSION_NAME>:<ZELLIJ_PANE_ID>`. Empty values count as unset. `lookup` reads one variable.
    #[must_use]
    pub fn surface_from_env(self, lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
        let read = |name: &str| lookup(name).filter(|value| !value.is_empty());
        match self {
            Self::Wmux => read("WMUX_SURFACE_ID"),
            Self::Cmux => read("CMUX_SURFACE_ID"),
            Self::Zellij => {
                let session = read("ZELLIJ_SESSION_NAME")?;
                let pane = read("ZELLIJ_PANE_ID")?;
                Some(format!("{session}:{pane}"))
            }
        }
    }

    /// The surface this process runs in, whichever host tells it: the first host of the three that does.
    #[must_use]
    pub fn own_surface(lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
        [Self::Wmux, Self::Cmux, Self::Zellij]
            .into_iter()
            .find_map(|host| host.surface_from_env(&lookup))
    }
}

/// Who pushes notifications to the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PushMode {
    /// The agent's own PushNotification, required before an ask.
    Claude,
    /// No push.
    None,
}

/// What resume does after a crash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CrashResume {
    /// Asks the user (a finding the dashboard shows); the tick resumes it by itself.
    #[default]
    Ask,
    /// Resume at logon.
    Always,
    /// Never resume by itself.
    Never,
}

/// When a lost session may be resumed without the user at hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeOccasion {
    /// The whole machine is resumed after a restart or a logon.
    Logon,
    /// The tick resumes it by itself, at any hour, with nobody asked.
    Tick,
}

impl CrashResume {
    /// Whether a task whose session was lost to a crash is resumed by itself on `occasion`.
    ///
    /// At logon only `always` resumes it; `ask` leaves it to the user. From the tick `always` and
    /// `ask` both do, since the user asked for unattended recovery; `never` does not.
    #[must_use]
    pub const fn allows(self, occasion: ResumeOccasion) -> bool {
        match (self, occasion) {
            (Self::Always, _) | (Self::Ask, ResumeOccasion::Tick) => true,
            (Self::Ask, ResumeOccasion::Logon) | (Self::Never, _) => false,
        }
    }
}

/// What a job does when the machine parks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParkPolicy {
    /// Wait for a fresh checkpoint, then stop.
    Checkpoint,
    /// Stop now, run again after resume.
    Rerun,
    /// Let it finish.
    Finish,
}

impl ParkPolicy {
    /// The stored and configured spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Checkpoint => "checkpoint",
            Self::Rerun => "rerun",
            Self::Finish => "finish",
        }
    }
}

impl fmt::Display for ParkPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

impl crate::Words for ParkPolicy {
    const WORDS: &'static [&'static str] = &["checkpoint", "rerun", "finish"];
}

impl std::str::FromStr for ParkPolicy {
    type Err = crate::vocabulary::UnknownWord;

    fn from_str(word: &str) -> Result<Self, Self::Err> {
        match word {
            "checkpoint" => Ok(Self::Checkpoint),
            "rerun" => Ok(Self::Rerun),
            "finish" => Ok(Self::Finish),
            other => Err(crate::vocabulary::UnknownWord {
                kind: "park policy",
                word: other.to_owned(),
                expected: <Self as crate::Words>::WORDS,
            }),
        }
    }
}

/// A worktree command: the built-in git worktree handling or a project script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum WorktreeCommand {
    /// `git worktree add -b {slug}` and `git worktree remove`.
    Builtin,
    /// A command template run in the main checkout.
    Command(String),
}

impl From<String> for WorktreeCommand {
    fn from(text: String) -> Self {
        if text == "builtin" {
            Self::Builtin
        } else {
            Self::Command(text)
        }
    }
}

impl From<WorktreeCommand> for String {
    fn from(command: WorktreeCommand) -> Self {
        match command {
            WorktreeCommand::Builtin => "builtin".to_owned(),
            WorktreeCommand::Command(text) => text,
        }
    }
}

/// How a project delivers a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum Delivery {
    /// The global skills' flow: branch, Conventional Commit, push, pull request.
    Pr,
    /// The project's own delivery command.
    Command(String),
}

impl From<String> for Delivery {
    fn from(text: String) -> Self {
        if text == "pr" {
            Self::Pr
        } else {
            Self::Command(text)
        }
    }
}

impl From<Delivery> for String {
    fn from(delivery: Delivery) -> Self {
        match delivery {
            Delivery::Pr => "pr".to_owned(),
            Delivery::Command(text) => text,
        }
    }
}

/// A GitHub-style repository, `owner/name`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Repo(String);

impl Repo {
    /// The repository a remote URL such as `git@github.com:owner/name.git` or `https://host/owner/name` names.
    #[must_use]
    pub fn from_remote(url: &str) -> Option<Self> {
        let mut parts = url
            .trim()
            .trim_end_matches('/')
            .trim_end_matches(".git")
            .rsplit(['/', ':']);
        let name = parts.next()?;
        let owner = parts.next()?;
        let repo = Self(format!("{owner}/{name}"));
        repo.is_valid().then_some(repo)
    }

    /// The repository as `owner/name`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn is_valid(&self) -> bool {
        self.0.split_once('/').is_some_and(|(owner, name)| {
            !owner.is_empty() && !name.is_empty() && !name.contains('/')
        })
    }
}

impl fmt::Display for Repo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The whole machine configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Machine-wide settings.
    pub machine: MachineConfig,
    /// Watchdog thresholds.
    #[serde(default)]
    pub watch: WatchConfig,
    /// The models: fixed in code, not a config section.
    #[serde(skip)]
    pub models: ModelsConfig,
    /// The Claude Code hooks.
    #[serde(default)]
    pub hooks: HooksConfig,
    /// Where new workers appear in their project's workspace.
    #[serde(default)]
    pub layout: LayoutConfig,
    /// Leads and their parts (`docs/leads.md`).
    #[serde(default)]
    pub leads: LeadsConfig,
    /// Installing releases with `headwork update` (`docs/autoupdate.md`).
    #[serde(default)]
    pub update: UpdateConfig,
    /// The agent-graph page the tick starts (`docs/dashboard.md`).
    #[serde(default)]
    pub dash: DashConfig,
    /// The long-lived tick (`headwork tick --loop`).
    #[serde(default)]
    pub tick: TickConfig,
    /// Token usage: how long per-response rows stay and the price table for the estimate (`docs/usage.md`).
    #[serde(default)]
    pub usage: crate::usage::UsageConfig,
    /// Reviews on the user's word (`docs/review-flows.md`).
    #[serde(default)]
    pub reviews: ReviewsConfig,
    /// The backlog list (`docs/backlog.md`);.
    #[serde(default)]
    pub backlog: BacklogConfig,
    /// The "Needs you" digest (`docs/backlog.md`).
    #[serde(default)]
    pub digest: DigestConfig,
    /// Which tick findings push to the phone.
    #[serde(default)]
    pub notify: NotifyConfig,
    /// The item runner (`docs/backlog.md`, section 17); only tests set it.
    #[serde(default, skip_serializing)]
    pub items: ItemsConfig,
    /// The machine-wide CPU and GPU gates (`docs/decisions/2026-11-26-gates-in-headwork.md`).
    #[serde(default)]
    pub gates: GatesConfig,
    /// The epic runner (`docs/backlog.md`, section 13).
    #[serde(default)]
    pub epics: EpicsConfig,
    /// The dashboard's dispatch of tickets (`docs/backlog.md`, section 15).
    #[serde(default)]
    pub dispatch: DispatchConfig,
    /// Projects by name.
    #[serde(default, rename = "project")]
    pub projects: BTreeMap<ProjectName, ProjectConfig>,
}

/// `[machine]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineConfig {
    /// The terminal host. Detected: cmux on macOS, wmux elsewhere.
    #[serde(default = "HostKind::detected")]
    pub host: HostKind,
    /// Who pushes notifications.
    #[serde(default = "default_push")]
    pub push: PushMode,
    /// The shell that runs project command templates, such as a worktree script. When absent it is Git Bash on
    /// Windows (beside the `git` on `PATH`, in Git's install folders, or on `PATH`, never WSL's `System32/bash.exe`)
    /// and `bash` elsewhere.
    #[serde(default)]
    pub shell: Option<String>,
    /// The terminal host's command line program; found on `PATH` or in its default install folder when absent.
    #[serde(default)]
    pub host_bin: Option<String>,
    /// The push outbox me-studio appends one JSON line to per failing streak; the tick pushes each new line to the phone.
    /// Absent means no outbox is read.
    #[serde(default)]
    pub push_outbox: Option<String>,
    /// The folder of the daily store copies, on the S: drive by design (`docs/store-backup.md`); `<home>/backups` when
    /// absent.
    #[serde(default)]
    pub backup_dir: Option<String>,
    /// This machine's name, which migration notes filter their `machines` by; `migrate apply --machine` gives it when absent.
    #[serde(default)]
    pub name: Option<String>,
}

/// `[watch]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WatchConfig {
    /// Free space that raises a warning.
    #[serde(skip_serializing)]
    pub disk_warn_gb: u32,
    /// Free space that pauses the queue.
    #[serde(skip_serializing)]
    pub disk_stop_gb: u32,
    /// Growth per minute that counts as runaway output.
    #[serde(skip_serializing)]
    pub growth_limit_gb_per_min: u32,
    /// A single file this large counts as runaway output.
    #[serde(skip_serializing)]
    pub file_limit_gb: u32,
    /// Minutes without a hook event before a session counts as stuck.
    #[serde(skip_serializing)]
    pub stuck_after_min: u32,
    /// Minutes a `merged` session may sit idle at its prompt (no hook event, no tool in flight, unchanged screen,
    /// nothing running) before it gives up its worker slot; 0 never frees it.
    #[serde(skip_serializing)]
    pub idle_free_merged_min: u32,
    /// Minutes an `in_review` session may sit idle at its prompt (no hook event, no tool in flight, unchanged screen,
    /// nothing running) before it gives up its worker slot; 0 never frees it.
    #[serde(skip_serializing)]
    pub idle_free_review_min: u32,
    /// Minutes a `working` session may sit quiet with nothing pending (no ask, job, part, background work, shell or open
    /// pull request) before the tick frees its worker slot and parks the task as a backlog
    /// item; 0 turns it off. A session is judged quiet only after `stuck_after_min`, so the effective wait is the larger of
    /// the two.
    #[serde(skip_serializing)]
    pub idle_park_working_min: u32,
    /// More live sessions than this raise the standing finding `many-sessions`; 0 turns it off. It refuses nothing.
    #[serde(skip_serializing)]
    pub many_sessions: u32,
    /// Seconds a spawning task may take to report `SessionStart` before it counts as failed.
    #[serde(skip_serializing)]
    pub spawn_timeout_s: u32,
    /// Minutes an ask may wait on the user before the next reminder.
    #[serde(skip_serializing)]
    pub ask_remind_min: u32,
    /// Minutes a merged task lingers before it starts closing.
    #[serde(skip_serializing)]
    pub merged_grace_min: u32,
    /// Minutes a task may stay open after its pull request merged before the standing finding `merged-idle` names it.
    #[serde(skip_serializing)]
    pub merged_idle_min: u32,
    /// Seconds a closing task may keep processes alive before the tick ends them.
    #[serde(skip_serializing)]
    pub closing_grace_s: u32,
    /// Seconds `close` gives a session's `claude` to leave after it typed `/exit` into its pane, before it ends the
    /// process tree; 0 skips `/exit`. Claude Code archives its Remote Control session at claude.ai as it exits, which a
    /// killed process never does, so a killed session stays listed in the Claude app.
    #[serde(skip_serializing)]
    pub exit_grace_s: u32,
    /// Days back that `headwork leftovers`, `doctor` and `board` look for Remote Control leftovers: sessions that ended
    /// without `/exit` and may still be listed in the Claude app. 0 looks at all time.
    #[serde(skip_serializing)]
    pub leftover_days: u32,
    /// Hours a standing tick finding stays silent before the user is told of it again; 0 tells each finding once.
    #[serde(skip_serializing)]
    pub retell_after_h: u32,
    /// Per finding kind, hours before it is told again, replacing `retell_after_h` (0 tells that kind once).
    #[serde(skip_serializing)]
    pub retell_after_h_by_rule: BTreeMap<FindingId, u32>,
    /// Folders the runaway check watches; `{temp}` stands for the temp folder, and folders of live tasks are always watched.
    pub roots: Vec<String>,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            disk_warn_gb: 15,
            disk_stop_gb: 5,
            growth_limit_gb_per_min: 1,
            file_limit_gb: 20,
            stuck_after_min: 30,
            idle_free_merged_min: 30,
            idle_free_review_min: 60,
            idle_park_working_min: 120,
            many_sessions: 20,
            spawn_timeout_s: 120,
            ask_remind_min: 120,
            merged_grace_min: 10,
            merged_idle_min: 60,
            closing_grace_s: 60,
            exit_grace_s: 15,
            leftover_days: 7,
            retell_after_h: 6,
            retell_after_h_by_rule: BTreeMap::new(),
            roots: Vec::new(),
        }
    }
}

/// `[models]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ModelsConfig {
    /// The model when a spawn names none.
    pub default: Model,
    /// The models a session may run.
    pub allowed: Vec<Model>,
    /// Fable needs the user's approval per task.
    pub fable_needs_user: bool,
    /// The model of a task kind when a spawn names none (`silent = "sonnet"`); a kind not listed takes `default`,
    /// except `explore`, which takes Opus.
    pub by_kind: BTreeMap<String, Model>,
}

impl ModelsConfig {
    /// The model a task of `kind` runs when its spawn names none: the configured one, else Opus for `explore` when it is
    /// allowed, else `default`.
    #[must_use]
    pub fn for_kind(&self, kind: &str) -> Model {
        if let Some(model) = self.by_kind.get(kind) {
            return *model;
        }
        if kind == EXPLORE_KIND && self.allows(Model::Opus) {
            return Model::Opus;
        }
        self.default
    }

    /// The model the parts of a lead of `lead_kind` run when their spawn names none: Sonnet for the parts of an
    /// exploration when it is allowed; `None` leaves the ordinary default.
    #[must_use]
    pub fn for_part(&self, lead_kind: &str) -> Option<Model> {
        (lead_kind == EXPLORE_KIND && self.allows(Model::Sonnet)).then_some(Model::Sonnet)
    }

    fn allows(&self, model: Model) -> bool {
        self.allowed.is_empty() || self.allowed.contains(&model)
    }
}

impl Default for ModelsConfig {
    fn default() -> Self {
        Self {
            default: Model::Sonnet,
            allowed: Model::ALL.to_vec(),
            fable_needs_user: true,
            by_kind: BTreeMap::new(),
        }
    }
}

/// `[hooks]`: how the Claude Code hooks act.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct HooksConfig {
    /// Retired: each rule's mode is [`RuleId::mode`]. Still read, so a machine that sets it keeps its behaviour: on, every
    /// rule blocks.
    pub enforce: bool,
    /// Retired: still read, so a rule listed here blocks even where its [`RuleId::mode`] only logs.
    pub enforce_rules: Vec<RuleId>,
    /// The plugin folder the launcher passes to `claude --plugin-dir`; none starts sessions without the plugin, and
    /// the launcher then reports the session as started itself.
    pub plugin_dir: Option<String>,
    /// Folders every managed session may write besides its own (Claude's memory and plans).
    pub writable: Vec<String>,
    /// Folders where a worker may write the files its brief lists on a `Writes:` line, and commit them in the
    /// repository that holds them, such as a notes folder where audits leave their reports.
    pub brief_writable: Vec<String>,
    /// A prompt the user typed this recently means they are at the pane: an ask needs no push and a plain reply is no
    /// silent stop. `0` never presumes them there. A push for an ask counts by its own window: sent since the turn's
    /// prompt, at most ten minutes ago.
    #[serde(skip_serializing)]
    pub push_window_secs: u32,
    /// How long an ask with no push yet waits for one, in milliseconds, before `ask-push` refuses it. Claude Code runs the
    /// `PreToolUse` hooks of one tool batch at once, so the record of a push sent in the same batch can land just after the
    /// ask's hook first looks. `0` does not wait, nor does a machine that keeps `ask-push` in shadow mode; at most
    /// [`PUSH_SETTLE_MS_MAX`].
    #[serde(skip_serializing)]
    pub push_settle_ms: u32,
    /// The stop gate presumes the user in a live chat for this long after their last prompt (or `push_window_secs` if
    /// that is longer), so a turn another session's message started during the chat is no silent stop. `0` leaves
    /// the stop gate on `push_window_secs` alone.
    #[serde(skip_serializing)]
    pub stop_presence_secs: u32,
    /// A sent file counts for a review ask within this many seconds.
    #[serde(skip_serializing)]
    pub file_window_secs: u32,
    /// The `SessionStart` hook of a task's session starts the plugin's MCP server once, asks it for its tools and tells the
    /// session when it cannot be reached (`docs/operations.md`). Off skips the probe.
    #[serde(skip_serializing)]
    pub mcp_probe: bool,
    /// The program the probe runs instead of `$HEADWORK_EXE`, else `headwork`.
    #[serde(skip_serializing)]
    pub mcp_probe_command: Option<String>,
}

/// The longest `[hooks] push_settle_ms`: a third of the plugin's 15 s `PreToolUse` hook timeout, which kills the hook and
/// leaves the ask neither refused nor logged.
pub const PUSH_SETTLE_MS_MAX: u32 = 5000;

impl HooksConfig {
    /// Whether a deny by this rule blocks the call: its mode in code, or the retired `enforce` and `enforce_rules` keys.
    #[must_use]
    pub fn enforces(&self, rule: RuleId) -> bool {
        rule.mode() == RuleMode::Enforce || self.enforce || self.enforce_rules.contains(&rule)
    }
}

impl Default for HooksConfig {
    fn default() -> Self {
        Self {
            enforce: false,
            enforce_rules: Vec::new(),
            plugin_dir: None,
            writable: vec![
                "~/.claude/projects".to_owned(),
                "~/.claude/plans".to_owned(),
            ],
            brief_writable: Vec::new(),
            push_window_secs: 120,
            push_settle_ms: 2000,
            stop_presence_secs: 300,
            file_window_secs: 300,
            mcp_probe: true,
            mcp_probe_command: None,
        }
    }
}

/// How a project's workspace shows its workers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayoutMode {
    /// Each worker gets a pane of its own, up to `layout.panes`; later ones stack as tabs.
    #[default]
    Panes,
    /// Every worker is a tab, as the host places it.
    Tabs,
    /// Every worker gets a workspace of its own, named after the task, holding one full-screen pane.
    Workspaces,
}

/// `[layout]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LayoutConfig {
    /// Panes, tabs or one workspace per worker.
    pub mode: LayoutMode,
    /// The most panes headwork splits a workspace into before workers stack as tabs; above 4 it acts as 4, since no pane
    /// is cut smaller than a quarter.
    pub panes: NonZeroU32,
    /// The title of a worker's pane or tab. `{name}` is `<project>-<slug>`, `{role}` the kind of session (`lead`, `part`,
    /// `reviewer` or `worker`), `{model}` the model, `{effort}` the effort word, or `?` when it is unknown.
    #[serde(skip_serializing)]
    pub title: String,
}

/// The default `[layout] title`.
pub const DEFAULT_TITLE: &str = "{name}";

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            mode: LayoutMode::Panes,
            panes: NonZeroU32::new(4).unwrap_or(NonZeroU32::MIN),
            title: DEFAULT_TITLE.to_owned(),
        }
    }
}

impl LayoutConfig {
    /// The title of a worker's pane or tab: the template with `{name}`, `{role}`, `{model}` and `{effort}` filled in.
    #[must_use]
    #[expect(
        clippy::literal_string_with_formatting_args,
        reason = "the placeholders are the config template's own, not format arguments"
    )]
    pub fn title_for(&self, name: &str, role: &str, model: &str, effort: Option<&str>) -> String {
        self.title
            .replace("{name}", name)
            .replace("{role}", role)
            .replace("{model}", model)
            .replace("{effort}", effort.unwrap_or("?"))
    }
}

/// A config key that is no longer read: it is stripped from the merged table before [`Config::parse`] checks it, and
/// every use is reported once per config hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetiredKey {
    /// The dotted key path; a `*` segment matches any table name or key, such as the project in `project.*.heavy_slots`.
    pub path: &'static str,
    /// When the key was retired, so the entry can be dropped after a release window.
    pub since: &'static str,
    /// The key that replaces it, with `*` standing for what the retired path's `*` matched. A rename moves the value
    /// there unless that key is set. `None` means the key is only ignored.
    pub replacement: Option<&'static str>,
}

/// Every key the config accepts with a warning and no effect, or as an old spelling of a current key.
pub const RETIRED_KEYS: &[RetiredKey] = &[
    RetiredKey {
        path: "machine.remote_control",
        since: "2026-12-04",
        replacement: None,
    },
    RetiredKey {
        path: "project.*.remote_control",
        since: "2026-12-04",
        replacement: None,
    },
    RetiredKey {
        path: "machine.rules_dir",
        since: "2026-12-04",
        replacement: None,
    },
    RetiredKey {
        path: "machine.resume_after_crash",
        since: "2026-12-04",
        replacement: None,
    },
    RetiredKey {
        path: "models",
        since: "2026-12-04",
        replacement: None,
    },
    RetiredKey {
        path: "project.*.models",
        since: "2026-12-04",
        replacement: None,
    },
    RetiredKey {
        path: "project.*.heavy_slots",
        since: "2026-11-25",
        replacement: None,
    },
    RetiredKey {
        path: "project.*.heavy_gate",
        since: "2026-11-25",
        replacement: None,
    },
    RetiredKey {
        path: "hooks.root_writable",
        since: "2026-11-25",
        replacement: None,
    },
    RetiredKey {
        path: "machine.max_workers",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "machine.max_children",
        since: "2026-11-25",
        replacement: None,
    },
    RetiredKey {
        path: "machine.idle_overflow",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "machine.notify_ntfy",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "project.*.max_workers",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "project.*.max_children",
        since: "2026-11-25",
        replacement: None,
    },
    RetiredKey {
        path: "leads.max_parts",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "reviews.unsettled_timeout_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "reviews.unsettled_fallback",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "leads.enabled",
        since: "2026-12-07",
        replacement: None,
    },
    RetiredKey {
        path: "reviews.enabled",
        since: "2026-12-07",
        replacement: None,
    },
    RetiredKey {
        path: "todo",
        since: "2026-11-25",
        replacement: Some("backlog"),
    },
    RetiredKey {
        path: "backlog.file",
        since: "2026-12-07",
        replacement: None,
    },
    RetiredKey {
        path: "backlog.leave_pointer",
        since: "2026-12-07",
        replacement: None,
    },
    RetiredKey {
        path: "hooks.orchestrator_repos",
        since: "2026-12-07",
        replacement: None,
    },
    RetiredKey {
        path: "night",
        since: "2026-12-08",
        replacement: None,
    },
    RetiredKey {
        path: "orchestrator",
        since: "2026-12-08",
        replacement: None,
    },
    RetiredKey {
        path: "hooks.orchestrator_writable",
        since: "2026-12-08",
        replacement: None,
    },
];

/// The tuning knobs that became constants in code (`docs/decisions/2026-12-03-tuning-knobs-are-constants.md`): stripped like
/// [`RETIRED_KEYS`], but kept apart because [`Config::parse_tuned`] lets tests set them.
pub const TUNING_KEYS: &[RetiredKey] = &[
    RetiredKey {
        path: "watch.disk_warn_gb",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.disk_stop_gb",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.growth_limit_gb_per_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.file_limit_gb",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.stuck_after_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.idle_free_merged_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.idle_free_review_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.idle_park_working_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.many_sessions",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.spawn_timeout_s",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.ask_remind_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.merged_grace_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.merged_idle_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.closing_grace_s",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.exit_grace_s",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.leftover_days",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.retell_after_h",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "watch.retell_after_h_by_rule",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "hooks.push_window_secs",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "hooks.push_settle_ms",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "hooks.stop_presence_secs",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "hooks.file_window_secs",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "hooks.mcp_probe",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "hooks.mcp_probe_command",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "reviews.lead_model",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "reviews.flows",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "reviews.parallel",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "reviews.floor",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "reviews.max_round_findings",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "reviews.max_task_findings",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "reviews.stall_after_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "reviews.connect_within_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "epics",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "digest",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "dash",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "backlog.stale_days",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "backlog.refine",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "backlog.refine_days",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "gates.held_long_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "gates.starved_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "update.project",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "update.poll_min",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "usage.keep_days",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "usage.nudge_context_k",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "items.max_running",
        since: "2026-12-08",
        replacement: None,
    },
    RetiredKey {
        path: "layout.title",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "leads.part_title",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "project.*.epic_max_parallel",
        since: "2026-12-03",
        replacement: None,
    },
    RetiredKey {
        path: "project.*.epic_integration",
        since: "2026-12-03",
        replacement: None,
    },
];

fn explicit_project_keys(table: &toml::Table) -> BTreeMap<String, Vec<String>> {
    let Some(projects) = table.get("project").and_then(toml::Value::as_table) else {
        return BTreeMap::new();
    };
    projects
        .iter()
        .filter_map(|(name, project)| {
            let project = project.as_table()?;
            let keys = DETECTED_KEYS
                .iter()
                .filter(|key| project.contains_key(**key))
                .map(|key| (*key).to_owned())
                .collect();
            Some((name.clone(), keys))
        })
        .collect()
}

/// A retired key a configuration set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetiredHit {
    /// The key as the configuration spelled it, such as `project.me-sim.heavy_slots`.
    pub key: String,
    /// When it was retired.
    pub since: &'static str,
    /// The key that replaces it, if any.
    pub replacement: Option<String>,
}

impl RetiredHit {
    /// One line naming the key and what to do about it.
    #[must_use]
    pub fn describe(&self) -> String {
        self.replacement.as_ref().map_or_else(
            || format!("{} (retired {}; ignored, remove it)", self.key, self.since),
            |new| format!("{} (retired {}; now {new})", self.key, self.since),
        )
    }
}

/// Removes every [`RETIRED_KEYS`] entry from a merged config table, moving renamed values to their new key, and
/// returns what it found, in table order per entry.
pub fn strip_retired_keys(table: &mut toml::Table) -> Vec<RetiredHit> {
    RETIRED_KEYS
        .iter()
        .chain(TUNING_KEYS)
        .flat_map(|entry| strip_entry(table, entry))
        .collect()
}

fn strip_entry(table: &mut toml::Table, entry: &RetiredKey) -> Vec<RetiredHit> {
    let segments: Vec<&str> = entry.path.split('.').collect();
    let mut hits = Vec::new();
    strip_at(table, &segments, &mut Vec::new(), entry, &mut hits);
    hits
}

fn strip_at(
    table: &mut toml::Table,
    segments: &[&str],
    names: &mut Vec<String>,
    entry: &RetiredKey,
    hits: &mut Vec<RetiredHit>,
) {
    let Some((head, rest)) = segments.split_first() else {
        return;
    };
    let matched: Vec<String> = if *head == "*" {
        table.keys().cloned().collect()
    } else if table.contains_key(*head) {
        vec![(*head).to_owned()]
    } else {
        Vec::new()
    };
    for name in matched {
        names.push(name.clone());
        if rest.is_empty() {
            retire_key(table, &name, names, entry, hits);
        } else if let Some(child) = table.get_mut(&name).and_then(toml::Value::as_table_mut) {
            strip_at(child, rest, names, entry, hits);
        }
        names.pop();
    }
}

fn retire_key(
    table: &mut toml::Table,
    name: &str,
    names: &[String],
    entry: &RetiredKey,
    hits: &mut Vec<RetiredHit>,
) {
    let wildcards = entry
        .path
        .split('.')
        .zip(names)
        .filter(|(segment, _)| *segment == "*")
        .map(|(_, name)| name.as_str());
    let mut wildcards = wildcards;
    let replacement = entry.replacement.map(|path| {
        path.split('.')
            .map(|segment| {
                if segment == "*" {
                    wildcards.next().unwrap_or(segment).to_owned()
                } else {
                    segment.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join(".")
    });
    hits.push(RetiredHit {
        key: names.join("."),
        since: entry.since,
        replacement,
    });
    let Some(value) = table.remove(name) else {
        return;
    };
    if let Some(new) = entry
        .replacement
        .and_then(|path| path.rsplit('.').next())
        .filter(|new| *new != "*")
        && !table.contains_key(new)
    {
        table.insert(new.to_owned(), value);
    }
}

/// `[project.<name>]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    /// The main checkout.
    pub main: String,
    /// A disabled project takes no new tasks.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Creates a task's worktree. Detected: the project's `scripts/worktree.sh new {slug}` when it has one, else built in.
    #[serde(default = "default_worktree_command")]
    pub worktree_new: WorktreeCommand,
    /// Removes it. Detected like `worktree_new`.
    #[serde(default = "default_worktree_command")]
    pub worktree_remove: WorktreeCommand,
    /// Where it lives.
    #[serde(default = "default_worktree_path")]
    pub worktree_path: String,
    /// How a change is delivered. Detected: `scripts/ship.sh` when the project has one, else the pull request flow.
    #[serde(default = "default_delivery")]
    pub deliver: Delivery,
    /// Who merges.
    #[serde(default = "default_merge_policy")]
    pub merge: MergePolicy,
    /// Task kinds that run in the main checkout, one at a time.
    #[serde(default)]
    pub main_only: Vec<String>,
    /// Commands only the user runs.
    #[serde(default)]
    pub user_only: Vec<String>,
    /// Repositories a worker may push to. Detected: the repository `origin` of the main checkout names.
    #[serde(default)]
    pub allowed_repos: Vec<Repo>,
    /// Paths a worker may read and never write.
    #[serde(default)]
    pub read_only_paths: Vec<String>,
    /// Paths outside its folder a worker of this project may write, and commit in the repository that holds them.
    #[serde(default)]
    pub extra_writable: Vec<ExtraWritable>,
    /// Review requirements.
    #[serde(default)]
    pub review: ReviewConfig,
    /// A command that must accept the scenes a task names before its `done` passes.
    #[serde(default)]
    pub done_check: Option<DoneCheckConfig>,
    /// Commands that must run as registered jobs.
    #[serde(default)]
    pub long_jobs: Vec<String>,
    /// Park handling per job kind.
    #[serde(default)]
    pub jobs: BTreeMap<String, JobConfig>,
    /// Overrides `machine.push`.
    #[serde(default)]
    pub push: Option<PushMode>,
    /// Workers of this project may run `headwork install` to try a build and a plain `headwork update` (no `--to`): the
    /// project is headwork itself.
    #[serde(default)]
    pub install: bool,
    /// The folder of the project's store migrations, relative to a checkout: an integration epic holds one migration
    /// in it (`docs/decisions/2026-11-29-epic-integration-branch.md`, point 7). A project-local file may set it.
    #[serde(default)]
    pub migrations: Option<String>,
    /// Overrides `[epics] max_parallel` for the epics of this project; 1 runs one stage of an epic at a time
    /// (`docs/backlog.md`, section 16). A project-local file may set it when the machine config does not.
    #[serde(default, skip_serializing)]
    pub epic_max_parallel: Option<u32>,
    /// Overrides `[epics] integration` for the epics of this project. Not a config key.
    #[serde(default, skip_serializing)]
    pub epic_integration: Option<bool>,
    /// The [`DETECTED_KEYS`] the configuration text set itself; [`ProjectConfig::apply_detected`] leaves them alone.
    #[serde(skip)]
    pub explicit: Vec<String>,
}

/// The project keys a repository shows, so the configuration need not set them.
pub const DETECTED_KEYS: &[&str] = &[
    "worktree_new",
    "worktree_remove",
    "worktree_path",
    "deliver",
    "merge",
    "allowed_repos",
    "install",
    "migrations",
];

/// The default `worktree_path`.
pub const DEFAULT_WORKTREE_PATH: &str = "{main}-{slug}";

/// The command a project's `scripts/worktree.sh` provides to create a worktree.
pub const WORKTREE_SCRIPT_NEW: &str = "scripts/worktree.sh new {slug}";

/// The command a project's `scripts/worktree.sh` provides to remove a worktree.
pub const WORKTREE_SCRIPT_REMOVE: &str = "scripts/worktree.sh remove {slug}";

/// The delivery command of a project that has its own ship script.
pub const SHIP_SCRIPT: &str = "scripts/ship.sh";

const fn default_worktree_command() -> WorktreeCommand {
    WorktreeCommand::Builtin
}

fn default_worktree_path() -> String {
    DEFAULT_WORKTREE_PATH.to_owned()
}

const fn default_delivery() -> Delivery {
    Delivery::Pr
}

const fn default_merge_policy() -> MergePolicy {
    MergePolicy::Deliver
}

/// What a main checkout shows about its project: the facts [`ProjectConfig::apply_detected`] fills keys from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Detected {
    /// The checkout has `scripts/worktree.sh`.
    pub worktree_script: bool,
    /// The checkout has `scripts/ship.sh`.
    pub ship_script: bool,
    /// The repository its `origin` remote names.
    pub origin: Option<Repo>,
    /// The checkout is headwork itself: workers may try a build with `headwork install`.
    pub is_headwork: bool,
    /// The folder of its store migrations, relative to the checkout.
    pub migrations: Option<String>,
}

/// One entry of a project's `extra_writable`: a file or folder outside the task's own folder that its workers may write,
/// and commit and push in the repository that holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraWritable {
    /// The file or folder; a folder grants everything below it.
    pub path: String,
    /// The task kinds it is for; empty grants it to every task of the project.
    #[serde(default)]
    pub kinds: Vec<String>,
}

impl ExtraWritable {
    /// Whether a task of this kind gets the path.
    #[must_use]
    pub fn applies_to(&self, kind: &str) -> bool {
        self.kinds.is_empty() || self.kinds.iter().any(|own| own == kind)
    }
}

/// `done_check` of a project: `command` plus the scenes the task names in `done`, run for the listed task kinds only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoneCheckConfig {
    /// The task kinds the check applies to.
    pub kinds: Vec<String>,
    /// The program and its leading arguments; the scenes follow as further arguments.
    pub command: Vec<String>,
}

/// `review` of a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ReviewConfig {
    /// A review ask needs a SendUserFile first.
    pub send_file: bool,
}

impl Default for ReviewConfig {
    fn default() -> Self {
        Self { send_file: true }
    }
}

/// `jobs.<kind>` of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobConfig {
    /// What a park does with it.
    pub park_policy: ParkPolicy,
    /// The checkpoint file for `checkpoint`.
    #[serde(default)]
    pub checkpoint: Option<String>,
}

/// A project-local `.headwork.toml`: it may add commands, never widen what the machine config allows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectOverlay {
    /// More commands that must run as registered jobs.
    #[serde(default)]
    pub long_jobs: Vec<String>,
    /// More commands only the user runs.
    #[serde(default)]
    pub user_only: Vec<String>,
    /// The project's migrations folder, when the machine config names none. Naming it only adds the epic's migration
    /// hold, so it narrows what a worker may do and never widens it.
    #[serde(default)]
    pub migrations: Option<String>,
}

/// The default `[leads] part_title`.
pub const DEFAULT_PART_TITLE: &str = "{part}";

/// `[leads]`: top-level tasks as leads that start parts of their own (`docs/leads.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LeadsConfig {
    /// The title of a part's tab. `{part}` is the part's own slug after its lead's, `{name}` the full task name,
    /// `{role}`, `{model}` and `{effort}` as in `[layout] title`.
    #[serde(skip_serializing)]
    pub part_title: String,
    /// A lead asks the user before its task closes: its own close and the tick's merged-grace close wait for the
    /// user's go on an ask headed `Close` (`docs/decisions.md`, 2026-11-21, leads ask before closing).
    pub ask_before_close: bool,
}

/// The kind of the part that runs a review: the reviewer lead (`docs/review-flows.md`).
pub const REVIEW_KIND: &str = "review";

/// The kind of an exploration: an audit, a shadow review or read-only research that ends in a report and a `Backlog` ask.
pub const EXPLORE_KIND: &str = "explore";

/// The flow a review takes when neither the user nor `[reviews] flows` names one.
pub const DEFAULT_FLOW: &str = "code";

/// `[reviews]`: reviews the user asks for with `review [<flow>] <level>` in a lead's tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ReviewsConfig {
    /// The model the reviewer lead runs: it coordinates; the flow's nodes carry the judgement.
    #[serde(skip_serializing)]
    pub lead_model: Model,
    /// The default flow by task kind; a kind not listed takes [`DEFAULT_FLOW`].
    #[serde(skip_serializing)]
    pub flows: BTreeMap<String, String>,
    /// At most this many nodes running at once per review.
    #[serde(skip_serializing)]
    pub parallel: NonZeroU32,
    /// The lightest severity delivered to the implementing lead (important > doubt > nit); lighter findings are listed
    /// for information and get no verify subagent. `nit` delivers everything.
    #[serde(skip_serializing)]
    pub floor: Severity,
    /// At most this many findings delivered per round; the rest are listed. 0 is no cap.
    #[serde(skip_serializing)]
    pub max_round_findings: u32,
    /// At most this many findings delivered over every review of one task; the rest are listed. 0 is no cap.
    #[serde(skip_serializing)]
    pub max_task_findings: u32,
    /// A running or rechecking review whose reviewer part is interrupted or has no live session, and which made no node
    /// progress for this many minutes, gets its reviewer respawned once, then fails. 0 never times out.
    #[serde(skip_serializing)]
    pub stall_after_min: u32,
    /// A running review whose reviewer part has a live session for this many minutes and never called `review_next` gets
    /// its reviewer respawned once, then fails (`docs/review-flows.md`, section 15). 0 never times out.
    #[serde(skip_serializing)]
    pub connect_within_min: u32,
}

/// What a decided finding's outcome is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnsettledFallback {
    /// The reviewer's finding stands and the implementing lead fixes it: the answer `Keep the finding`.
    Keep,
    /// The dispute is accepted and the finding dropped: the answer `Drop it`.
    Accept,
}

impl UnsettledFallback {
    /// The word of the setting.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Accept => "accept",
        }
    }
}

impl ReviewsConfig {
    /// The flow for a task of this kind when the user named none.
    #[must_use]
    pub fn flow_for(&self, kind: &str) -> &str {
        self.flows.get(kind).map_or(DEFAULT_FLOW, String::as_str)
    }
}

impl Default for ReviewsConfig {
    fn default() -> Self {
        Self {
            lead_model: Model::Sonnet,
            flows: BTreeMap::new(),
            parallel: NonZeroU32::new(6).unwrap_or(NonZeroU32::MIN),
            floor: Severity::Doubt,
            max_round_findings: 20,
            max_task_findings: 40,
            stall_after_min: 30,
            connect_within_min: 10,
        }
    }
}

/// The task kind that still means `close = silent` when a spawn names no close mode (`docs/decisions.md`, 2026-11-22, the
/// silent kind; 2026-11-23, silent became a flag).
pub const SILENT_KIND: &str = "silent";

impl LeadsConfig {
    /// Whether a lead whose task has this close mode always asks the user before its task closes: `ask_before_close` is on
    /// and the mode is [`CloseMode::Confirm`].
    #[must_use]
    pub fn asks_before_close(&self, close: CloseMode) -> bool {
        self.ask_before_close && close == CloseMode::Confirm
    }

    /// Whether a lead whose task has this close mode closes without asking while the task is clean: `ask_before_close`
    /// is on and the mode is [`CloseMode::AutoWhenClean`].
    #[must_use]
    pub fn closes_when_clean(&self, close: CloseMode) -> bool {
        self.ask_before_close && close == CloseMode::AutoWhenClean
    }

    /// A part's tab title: `part_title` with its placeholders filled in.
    #[must_use]
    #[expect(
        clippy::literal_string_with_formatting_args,
        reason = "the placeholders are the config template's own, not format arguments"
    )]
    pub fn title_for(
        &self,
        part: &str,
        name: &str,
        role: &str,
        model: &str,
        effort: Option<&str>,
    ) -> String {
        self.part_title
            .replace("{part}", part)
            .replace("{name}", name)
            .replace("{role}", role)
            .replace("{model}", model)
            .replace("{effort}", effort.unwrap_or("?"))
    }
}

impl Default for LeadsConfig {
    fn default() -> Self {
        Self {
            part_title: DEFAULT_PART_TITLE.to_owned(),
            ask_before_close: true,
        }
    }
}

/// `[update]`: installing headwork's own releases with `headwork update` (`docs/autoupdate.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct UpdateConfig {
    /// Whether updates run at all; off until the user turns it on. `headwork update --to` works either way.
    pub enabled: bool,
    /// The configured project whose main checkout carries the plugin and whose first `allowed_repos` entry is the
    /// repository releases come from. It must be configured, with a repository, while `enabled` is on.
    #[serde(skip_serializing)]
    pub project: ProjectName,
    /// How often the tick asks GitHub for a new release, in minutes; `0` turns the tick trigger off.
    #[serde(skip_serializing)]
    pub poll_min: u32,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            project: ProjectName::headwork(),
            poll_min: 15,
        }
    }
}

/// `[backlog]`: the backlog list's refinement (`docs/backlog.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BacklogConfig {
    /// Days after which an item with no task, notes or dates counts as stale in `backlog refine`.
    #[serde(skip_serializing)]
    pub stale_days: u32,
    /// Whether the tick applies the safe findings of `backlog refine` once a day, at the digest hour.
    #[serde(skip_serializing)]
    pub refine: bool,
    /// Days without a logged refinement (a read of `backlog refine` that is not `--apply`) before the digest says
    /// `backlog refine due`.
    #[serde(skip_serializing)]
    pub refine_days: u32,
}

impl Default for BacklogConfig {
    fn default() -> Self {
        Self {
            stale_days: crate::backlog::DEFAULT_STALE_DAYS,
            refine: true,
            refine_days: 7,
        }
    }
}

/// `[digest]`: the "Needs you" digest (`docs/backlog.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DigestConfig {
    /// Hours a tick finding stays open before the digest lists it.
    #[serde(skip_serializing)]
    pub finding_hours: u32,
    /// Whether the tick pushes the digest to the user once a day.
    #[serde(skip_serializing)]
    pub push: bool,
    /// The local hour (0 to 23) from which the daily push may go out.
    #[serde(skip_serializing)]
    pub push_hour: u8,
}

/// Which tick findings reach the phone as a host notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyPush {
    /// Every finding that carries a notice.
    #[default]
    All,
    /// Failures only ([`FindingId::is_failure`]); asks and the digest still push, other findings are digest-only.
    Failures,
}

/// `[notify]`: the notification policy (`docs/operations.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NotifyConfig {
    /// Which tick findings push.
    pub push: NotifyPush,
}

impl NotifyConfig {
    /// Whether a finding of this kind may push under the policy.
    #[must_use]
    pub const fn pushes(self, rule: FindingId) -> bool {
        match self.push {
            NotifyPush::All => true,
            NotifyPush::Failures => rule.is_failure(),
        }
    }
}

impl Default for DigestConfig {
    fn default() -> Self {
        Self {
            finding_hours: 3,
            push: true,
            push_hour: 9,
        }
    }
}

/// `[items]`: the item runner (`docs/backlog.md`, section 17). A tuning knob ([`TUNING_KEYS`]): only tests set it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ItemsConfig {
    /// Items with the user's go in progress at once; 0 is no limit.
    pub max_running: u32,
}

impl Default for ItemsConfig {
    fn default() -> Self {
        Self { max_running: 3 }
    }
}

/// `[epics]`: the epic runner (`docs/backlog.md`, section 13). Any layer may set it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct EpicsConfig {
    /// Children of one epic in progress at once, explore children aside; 0 is no limit.
    #[serde(skip_serializing)]
    pub max_parallel: u32,
    /// Re-plans of one epic before the runner blocks it for the user's decision (`epic-churn`); 0 is no limit.
    #[serde(skip_serializing)]
    pub max_replans: u32,
    /// The task kinds the runner starts and an explorer may plan; must hold `explore` (the runner's re-plans). `review`,
    /// `silent`, a kind main-only in the child's project and a kind an entry of that project's `extra_writable` applies
    /// to are never started, even when listed; an entry with no `kinds` applies to every kind, so the runner starts
    /// nothing in such a project.
    #[serde(skip_serializing)]
    pub kinds: Vec<String>,
    /// Whether an epic whose project [`takes_integration`] runs on an epic integration branch: its parts merge into the
    /// epic branch, a dependent may start before its predecessor's review ends, and one integration child merges the
    /// whole epic into the default branch (`docs/decisions/2026-11-29-epic-integration-branch.md`).
    #[serde(skip_serializing)]
    pub integration: bool,
    /// The review level of the integration child: 1 or 2.
    #[serde(skip_serializing)]
    pub integration_review: u8,
}

impl EpicsConfig {
    /// The children of one epic of `project` in progress at once: the project's `epic_max_parallel`, else `max_parallel`.
    #[must_use]
    pub fn max_parallel_for(&self, project: Option<&ProjectConfig>) -> u32 {
        project
            .and_then(|project| project.epic_max_parallel)
            .unwrap_or(self.max_parallel)
    }

    /// Whether epics of `project` run on an integration branch by configuration: the project's `epic_integration`, else
    /// `integration` unless the project itself runs one stage at a time (its own `epic_max_parallel = 1`, stages straight
    /// to the default branch). A machine-wide `[epics] max_parallel = 1` caps stages but keeps the integration branch.
    #[must_use]
    pub fn integration_for(&self, project: Option<&ProjectConfig>) -> bool {
        let project_cap = project.and_then(|project| project.epic_max_parallel);
        project
            .and_then(|project| project.epic_integration)
            .unwrap_or_else(|| self.integration && project_cap != Some(1))
    }
}

impl Default for EpicsConfig {
    fn default() -> Self {
        Self {
            max_parallel: 3,
            max_replans: 5,
            kinds: vec!["code".to_owned(), EXPLORE_KIND.to_owned()],
            integration: true,
            integration_review: 1,
        }
    }
}

/// `[dispatch]`: what starts without a plan the user approved.
///
/// "Start now" from the dashboard (`docs/decisions/2026-12-07-start-now.md`), and the analysis runner's analyzers
/// (`docs/decisions/2026-12-08-analysis-runner.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DispatchConfig {
    /// The task kinds "Start now" may spawn for a ticket never analyzed; any other kind is refused.
    pub start_now_kinds: Vec<String>,
    /// Analyzers alive at once before the analysis runner starts another for an idea never analyzed, counted inside
    /// `[watch] many_sessions`; 0 turns the runner off.
    pub max_analyzers: u32,
}

impl DispatchConfig {
    /// Whether "Start now" may spawn a task of `kind`.
    #[must_use]
    pub fn allows_start_now(&self, kind: &str) -> bool {
        self.start_now_kinds.iter().any(|own| own == kind)
    }
}

impl Default for DispatchConfig {
    fn default() -> Self {
        Self {
            start_now_kinds: vec!["code".to_owned(), EXPLORE_KIND.to_owned()],
            max_analyzers: 1,
        }
    }
}

/// Whether a project's epics can run on an integration branch.
///
/// It can when it creates its worktrees with the built-in command, or with a `worktree_new` template that names `{base}`,
/// the ref a new branch starts from. Any other template could start a part on the wrong base.
#[must_use]
pub fn takes_integration(project: &ProjectConfig) -> bool {
    match &project.worktree_new {
        WorktreeCommand::Builtin => true,
        WorktreeCommand::Command(template) => template.contains("{base}"),
    }
}

/// `[gates]`: the machine-wide slots heavy commands hold while they run (`docs/decisions/2026-11-26-gates-in-headwork.md`).
///
/// Every key has a default, so a machine needs no change for the gates. The environment `HEADWORK_GATE_DIR` overrides
/// `dir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GatesConfig {
    /// Slots of the `cpu` class: cargo build, test, clippy and bench, `check.sh`, renders, scans, `git gc`.
    pub cpu: NonZeroU32,
    /// Slots of the `gpu` class: training.
    pub gpu: NonZeroU32,
    /// The slot root; `%LOCALAPPDATA%/heavy-slots` when absent, else `~/.heavy-slots`. `~` is expanded.
    pub dir: Option<String>,
    /// Minutes after which a `cpu` holder counts as held long.
    #[serde(skip_serializing)]
    pub held_long_min: u32,
    /// Minutes after which a waiter counts as starved.
    #[serde(skip_serializing)]
    pub starved_min: u32,
}

impl GatesConfig {
    /// The slot count of a class.
    #[must_use]
    pub const fn count(&self, class: crate::gate::GateClass) -> NonZeroU32 {
        match class {
            crate::gate::GateClass::Cpu => self.cpu,
            crate::gate::GateClass::Gpu => self.gpu,
        }
    }
}

impl Default for GatesConfig {
    fn default() -> Self {
        Self {
            cpu: crate::gate::default_count(crate::gate::GateClass::Cpu),
            gpu: crate::gate::default_count(crate::gate::GateClass::Gpu),
            dir: None,
            held_long_min: 45,
            starved_min: 30,
        }
    }
}

/// `[tick]`: the long-lived tick that `headwork tick --loop` runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TickConfig {
    /// Seconds between two runs of the loop, from the end of one run to the start of the next.
    pub every_s: u32,
    /// Seconds between two fast passes, which run only the stages that start no child process in a quiet state.
    pub fast_s: u32,
}

impl TickConfig {
    /// The shortest interval a config may set.
    pub const MIN_EVERY_S: u32 = 10;
    /// The longest interval a config may set: one day.
    pub const MAX_EVERY_S: u32 = 86_400;
}

impl Default for TickConfig {
    fn default() -> Self {
        Self {
            every_s: 300,
            fast_s: 60,
        }
    }
}

/// `[dash]`: the agent-graph page (`docs/dashboard.md`) the tick starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DashConfig {
    /// Whether the tick also starts `headwork dash` when nothing listens on `port`.
    #[serde(skip_serializing)]
    pub enabled: bool,
    /// The loopback port the page is served on.
    #[serde(skip_serializing)]
    pub port: u16,
}

impl Default for DashConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            port: 8740,
        }
    }
}

impl Config {
    /// The repository releases come from: the first `allowed_repos` entry of `[update] project`, when that project is
    /// configured with one.
    #[must_use]
    pub fn update_repo(&self) -> Option<&Repo> {
        self.project(&self.update.project)?.allowed_repos.first()
    }
}

const fn yes() -> bool {
    true
}

const fn default_push() -> PushMode {
    PushMode::Claude
}

impl Config {
    /// Parses and validates a machine configuration.
    ///
    /// # Errors
    ///
    /// Returns a [`ConfigError`] when the text does not parse, does not match the model, or breaks a rule:
    /// the default model outside the allowed set, a project allowing a model the machine does not, disk thresholds
    /// out of order, an unknown template placeholder, or a malformed repository.
    pub fn parse(text: &str, origin: &str) -> Result<Self, ConfigError> {
        Self::parse_reporting(text, origin).map(|(config, _)| config)
    }

    /// Like [`Config::parse`], and also returns the [`RETIRED_KEYS`] the text set, which the parse stripped.
    ///
    /// # Errors
    ///
    /// The same as [`Config::parse`].
    pub fn parse_reporting(
        text: &str,
        origin: &str,
    ) -> Result<(Self, Vec<RetiredHit>), ConfigError> {
        Self::parse_with(text, origin, true)
    }

    /// Like [`Config::parse`], but a [`TUNING_KEYS`] entry in the text sets its constant instead of being stripped. For
    /// tests that need a short timer or a small limit; no config layer is read this way.
    ///
    /// # Errors
    ///
    /// The same as [`Config::parse`].
    pub fn parse_tuned(text: &str, origin: &str) -> Result<Self, ConfigError> {
        Self::parse_with(text, origin, false).map(|(config, _)| config)
    }

    fn parse_with(
        text: &str,
        origin: &str,
        strip_tuning: bool,
    ) -> Result<(Self, Vec<RetiredHit>), ConfigError> {
        let parse_error = |source| ConfigError::Parse {
            origin: origin.to_owned(),
            detail: Box::new(source),
        };
        let mut table: toml::Table = toml::from_str(text).map_err(parse_error)?;
        let mut retired = Vec::new();
        for entry in RETIRED_KEYS
            .iter()
            .chain(TUNING_KEYS.iter().filter(|_| strip_tuning))
        {
            retired.extend(strip_entry(&mut table, entry));
        }
        let explicit = explicit_project_keys(&table);
        let mut config: Self = toml::Value::Table(table).try_into().map_err(parse_error)?;
        for (name, project) in &mut config.projects {
            project.explicit = explicit.get(name.as_str()).cloned().unwrap_or_default();
        }
        config.validate()?;
        Ok((config, retired))
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if !(TickConfig::MIN_EVERY_S..=TickConfig::MAX_EVERY_S).contains(&self.tick.every_s) {
            return Err(ConfigError::TickEvery(self.tick.every_s));
        }
        if !(TickConfig::MIN_EVERY_S..=TickConfig::MAX_EVERY_S).contains(&self.tick.fast_s) {
            return Err(ConfigError::TickFast(self.tick.fast_s));
        }
        if self.update.enabled {
            let project = &self.update.project;
            if self.project(project).is_none() {
                return Err(ConfigError::UpdateProject(project.clone()));
            }
        }
        self.projects
            .iter()
            .try_for_each(|(name, project)| project.validate(name))
    }

    /// Fails when `[update]` is on and its project has no repository to take releases from. Run after
    /// [`ProjectConfig::apply_detected`], since the repository may be the detected one.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::UpdateRepo`] when there is none.
    pub fn check_update_repo(&self) -> Result<(), ConfigError> {
        if self.update.enabled && self.update_repo().is_none() {
            return Err(ConfigError::UpdateRepo(self.update.project.clone()));
        }
        Ok(())
    }

    /// The [`RETIRED_KEYS`] a configuration text sets. Text that does not parse has none.
    #[must_use]
    pub fn retired_keys(text: &str) -> Vec<RetiredHit> {
        toml::from_str::<toml::Table>(text)
            .map(|mut table| strip_retired_keys(&mut table))
            .unwrap_or_default()
    }

    /// The project with this name.
    #[must_use]
    pub fn project(&self, name: &ProjectName) -> Option<&ProjectConfig> {
        self.projects.get(name)
    }

    /// The push mode a project's sessions run under: the project's own `push`, else `[machine] push`.
    #[must_use]
    pub fn effective_push(&self, project: Option<&ProjectName>) -> PushMode {
        project
            .and_then(|name| self.project(name))
            .and_then(|project| project.push)
            .unwrap_or(self.machine.push)
    }

    /// Every project's user-only commands, sorted and without repeats. A session of any project is held to all of
    /// them: a me-sim worker can run me-studio's publisher as easily as its own scripts.
    #[must_use]
    pub fn all_user_only(&self) -> Vec<String> {
        let mut all: Vec<String> = self
            .projects
            .values()
            .flat_map(|project| project.user_only.iter().cloned())
            .collect();
        all.sort();
        all.dedup();
        all
    }

    /// The models a project's sessions may run: all of them.
    #[must_use]
    pub fn allowed_models(&self, _project: &ProjectConfig) -> Vec<Model> {
        self.models.allowed.clone()
    }
}

impl ProjectConfig {
    fn validate(&self, name: &ProjectName) -> Result<(), ConfigError> {
        if self.done_check.as_ref().is_some_and(|check| {
            check.kinds.is_empty()
                || check
                    .command
                    .first()
                    .is_none_or(|program| program.trim().is_empty())
        }) {
            return Err(ConfigError::EmptyDoneCheck(name.clone()));
        }
        if let Some(repo) = self.allowed_repos.iter().find(|repo| !repo.is_valid()) {
            return Err(ConfigError::BadRepo {
                project: name.clone(),
                repo: repo.0.clone(),
            });
        }
        self.templates().try_for_each(|(field, template)| {
            check_template(template).map_err(|problem| ConfigError::Template {
                project: name.clone(),
                field,
                problem,
            })
        })
    }

    fn templates(&self) -> impl Iterator<Item = (String, &str)> {
        fn command<'a>(field: &str, command: &'a WorktreeCommand) -> Option<(String, &'a str)> {
            match command {
                WorktreeCommand::Builtin => None,
                WorktreeCommand::Command(text) => Some((field.to_owned(), text.as_str())),
            }
        }
        let deliver = match &self.deliver {
            Delivery::Pr => None,
            Delivery::Command(text) => Some(("deliver".to_owned(), text.as_str())),
        };
        let checkpoints = self.jobs.iter().filter_map(|(kind, job)| {
            job.checkpoint
                .as_deref()
                .map(|text| (format!("jobs.{kind}.checkpoint"), text))
        });
        [
            command("worktree_new", &self.worktree_new),
            command("worktree_remove", &self.worktree_remove),
            Some(("worktree_path".to_owned(), self.worktree_path.as_str())),
            deliver,
        ]
        .into_iter()
        .flatten()
        .chain(checkpoints)
    }

    /// Fills every [`DETECTED_KEYS`] key the configuration did not set from what the repository shows, and returns the keys
    /// the configuration did set to what detection finds anyway: those can be dropped.
    pub fn apply_detected(&mut self, detected: &Detected) -> Vec<&'static str> {
        let (new, remove) = if detected.worktree_script {
            (
                WorktreeCommand::Command(WORKTREE_SCRIPT_NEW.to_owned()),
                WorktreeCommand::Command(WORKTREE_SCRIPT_REMOVE.to_owned()),
            )
        } else {
            (WorktreeCommand::Builtin, WorktreeCommand::Builtin)
        };
        let deliver = if detected.ship_script {
            Delivery::Command(SHIP_SCRIPT.to_owned())
        } else {
            Delivery::Pr
        };
        let repos: Vec<Repo> = detected.origin.iter().cloned().collect();
        let migrations = detected.migrations.clone();
        let mut droppable = Vec::new();
        let set = |key: &str| self.explicit.iter().any(|own| own == key);
        let (set_new, set_remove, set_deliver, set_repos, set_install, set_migrations) = (
            set("worktree_new"),
            set("worktree_remove"),
            set("deliver"),
            set("allowed_repos"),
            set("install"),
            set("migrations"),
        );
        let mut note = |key: &'static str, explicit: bool, same: bool| {
            if explicit && same {
                droppable.push(key);
            }
        };
        note("worktree_new", set_new, self.worktree_new == new);
        note(
            "worktree_remove",
            set_remove,
            self.worktree_remove == remove,
        );
        note(
            "worktree_path",
            set("worktree_path"),
            self.worktree_path == DEFAULT_WORKTREE_PATH,
        );
        note("deliver", set_deliver, self.deliver == deliver);
        note("merge", set("merge"), self.merge == MergePolicy::Deliver);
        note("allowed_repos", set_repos, self.allowed_repos == repos);
        note("install", set_install, self.install && detected.is_headwork);
        note(
            "migrations",
            set_migrations,
            migrations.is_some() && self.migrations == migrations,
        );
        if !set_new {
            self.worktree_new = new;
        }
        if !set_remove {
            self.worktree_remove = remove;
        }
        if !set_deliver {
            self.deliver = deliver;
        }
        if !set_repos {
            self.allowed_repos = repos;
        }
        if !set_install {
            self.install = detected.is_headwork;
        }
        if !set_migrations && self.migrations.is_none() {
            self.migrations = migrations;
        }
        droppable
    }

    /// Whether a task kind must run in the main checkout.
    #[must_use]
    pub fn is_main_only(&self, kind: &str) -> bool {
        self.main_only.iter().any(|main_only| main_only == kind)
    }

    /// Adds a project-local overlay's commands, and its migrations folder when the machine config names none.
    #[must_use]
    pub fn with_overlay(mut self, overlay: ProjectOverlay) -> Self {
        self.long_jobs.extend(overlay.long_jobs);
        self.user_only.extend(overlay.user_only);
        if self.migrations.is_none() {
            self.migrations = overlay.migrations;
        }
        self
    }
}

impl ProjectOverlay {
    /// Parses a project-local `.headwork.toml`.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::OverlayKey`] for any key other than [`OVERLAY_KEYS`], such as `allowed_repos` or
    /// `models`, and [`ConfigError::Parse`] when the text does not parse.
    pub fn parse(text: &str, origin: &str) -> Result<Self, ConfigError> {
        let parse_error = |source| ConfigError::Parse {
            origin: origin.to_owned(),
            detail: Box::new(source),
        };
        let mut table: toml::Table = toml::from_str(text).map_err(parse_error)?;
        for key in RETIRED_OVERLAY_KEYS {
            table.remove(*key);
        }
        if let Some(key) = table
            .keys()
            .find(|key| !OVERLAY_KEYS.contains(&key.as_str()))
        {
            return Err(ConfigError::OverlayKey {
                origin: origin.to_owned(),
                key: key.clone(),
            });
        }
        table.try_into().map_err(parse_error)
    }
}

/// Checks that every `{placeholder}` in a template is known.
///
/// # Errors
///
/// Returns a [`TemplateProblem`] for an unknown placeholder or an unclosed brace.
pub fn check_template(template: &str) -> Result<(), TemplateProblem> {
    check_template_with(template, PLACEHOLDERS)
}

/// Checks that every `{placeholder}` in a template is one of `known`.
///
/// # Errors
///
/// Returns a [`TemplateProblem`] for an unknown placeholder or an unclosed brace.
pub fn check_template_with(template: &str, known: &[&str]) -> Result<(), TemplateProblem> {
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let after = rest.get(open + 1..).unwrap_or_default();
        let close = after.find('}').ok_or(TemplateProblem::Unclosed)?;
        let name = after.get(..close).unwrap_or_default();
        if !known.contains(&name) {
            return Err(TemplateProblem::Unknown(name.to_owned()));
        }
        rest = after.get(close + 1..).unwrap_or_default();
    }
    Ok(())
}

/// Fills a template's `{placeholders}` from `lookup`.
///
/// # Errors
///
/// Returns a [`TemplateProblem`] for an unclosed brace or a placeholder `lookup` has no value for.
pub fn expand_template<'a>(
    template: &str,
    lookup: impl Fn(&str) -> Option<&'a str>,
) -> Result<String, TemplateProblem> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(rest.get(..open).unwrap_or_default());
        let after = rest.get(open + 1..).unwrap_or_default();
        let close = after.find('}').ok_or(TemplateProblem::Unclosed)?;
        let name = after.get(..close).unwrap_or_default();
        out.push_str(lookup(name).ok_or_else(|| TemplateProblem::Unknown(name.to_owned()))?);
        rest = after.get(close + 1..).unwrap_or_default();
    }
    out.push_str(rest);
    Ok(out)
}

/// The values a task's command templates see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskVars<'a> {
    /// The task's slug.
    pub slug: &'a str,
    /// The task's branch.
    pub branch: &'a str,
    /// The project's main checkout.
    pub main: &'a str,
    /// The task's worktree, empty until it is known.
    pub worktree: &'a str,
    /// The ref the task's new branch starts from (`origin/<base branch>` for a part of an integration epic); `{base}` is
    /// [`DEFAULT_BASE`] when there is none.
    pub base: Option<&'a str>,
}

/// What `{base}` expands to for a task with no base of its own: the main checkout's `HEAD`, where the built-in command
/// starts a branch.
pub const DEFAULT_BASE: &str = "HEAD";

impl<'a> TaskVars<'a> {
    /// The value of a placeholder.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&'a str> {
        match name {
            "slug" => Some(self.slug),
            "branch" => Some(self.branch),
            "main" => Some(self.main),
            "worktree" => Some(self.worktree),
            "base" => Some(self.base.unwrap_or(DEFAULT_BASE)),
            _ => None,
        }
    }

    /// Fills a template with these values.
    ///
    /// # Errors
    ///
    /// Returns a [`TemplateProblem`] for a placeholder a task has no value for, such as `{out}`.
    pub fn expand(&self, template: &str) -> Result<String, TemplateProblem> {
        expand_template(template, |name| self.get(name))
    }
}

/// Expands a leading `~` to the home folder.
#[must_use]
pub fn expand_home(path: &str, home: &Path) -> PathBuf {
    path.strip_prefix('~').map_or_else(
        || PathBuf::from(path),
        |rest| home.join(rest.trim_start_matches(['/', '\\'])),
    )
}
