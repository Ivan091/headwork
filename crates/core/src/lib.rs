//! The pure core of headwork: the lifecycle state machine, its guards, the hook rules and the config model.
//!
//! Nothing here performs I/O; the store and the binary feed it data and act on its decisions.

pub mod admission;
pub mod ask_paths;
pub mod backlog;
pub mod claude_overlap;
pub mod clean;
pub mod config;
pub mod config_lint;
pub mod digest;
pub mod eval;
pub mod exit;
pub mod exit_verdict;
pub mod flags;
pub mod gate;
pub mod guard;
pub mod hook_event;
pub mod kanban;
pub mod kept;
pub mod kill_plan;
pub mod layout;
pub mod lead;
pub mod lifecycle;
pub mod loop_config;
pub mod loop_cycle;
pub mod migrate;
pub mod names;
pub mod needs_you;
pub mod numbers;
pub mod platform;
pub mod pr_comments;
pub mod process;
pub mod proposals;
pub mod quiet;
pub mod reap;
pub mod release;
pub mod removal;
pub mod restart;
pub mod review;
pub mod sandbox;
pub mod sidebar;
pub mod slots;
pub mod snapshot;
pub mod stalls;
pub mod stuck;
pub mod test_guard;
pub mod tick_cadence;
pub mod tick_loop;
pub mod update;
pub mod usage;
pub mod user_go;
pub mod verdict;
pub mod video_flow;
pub mod vocabulary;
pub mod wait;
pub mod wake;
pub mod watch;
pub mod wip;

pub use admission::{AdmissionRefusal, Admitted, TaskRequest, admit};
pub use config::{
    Config, ConfigError, ConsoleConfig, DeskConfig, DigestConfig, DispatchConfig, EXPLORE_KIND,
    GatesConfig, LayoutConfig, LayoutMode, LeadsConfig, LoopConfig, PlannedStart, ProjectConfig,
    REVIEW_KIND, ReviewsConfig, SILENT_KIND, StandingConfig, UnsettledFallback, UpdateConfig,
};
pub use flags::{
    DecidedBy, FlagDecision, FlagPrompt, Flags, MergeRefusal, PlanMoment, PlannedReview,
    TableFacts, check_merge,
};
pub use guard::{Decision, Rewrite, Verdict};
pub use lead::{
    QueueEntry, QueueKey, ShapeError, StatusFacts, TaskShape, TaskStatus, queue_order, status,
};
pub use lifecycle::{DispatchGate, Refusal, Step, TaskSnapshot, Trigger, apply};
pub use names::{NameError, ProjectName, Slug, TaskName};
pub use platform::Platform;
pub use vocabulary::{
    Actor, AskKind, AskState, ChecksState, CloseMode, Effort, FindingId, FindingVerdict, JobMove,
    JobState, MachineMode, MergeMode, Mergeable, Model, NodeState, ParkCause, PermissionMode,
    PlaceKind, PrFacts, PullState, RecapKind, Resolution, ReviewDecision, ReviewOutcome,
    ReviewState, Role, RuleId, SessionState, Severity, TaskState, UnknownWord, UsageGroup,
    UsageRole, Words, join_words,
};
