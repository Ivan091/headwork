//! The pure core of headwork: the lifecycle state machine, its guards, the hook rules and the config model.
//!
//! Nothing here performs I/O; the store and the binary feed it data and act on its decisions.

pub mod admission;
pub mod backlog;
pub mod clean;
pub mod config;
pub mod digest;
pub mod exit;
pub mod flags;
pub mod gate;
pub mod graph;
pub mod guard;
pub mod kanban;
pub mod ladder;
pub mod layout;
pub mod lead;
pub mod leftover;
pub mod lifecycle;
pub mod migrate;
pub mod names;
pub mod platform;
pub mod process;
pub mod reap;
pub mod removal;
pub mod restart;
pub mod review;
pub mod sandbox;
pub mod slots;
pub mod stuck;
pub mod update;
pub mod usage;
pub mod user_go;
pub mod video_flow;
pub mod vocabulary;
pub mod wait;
pub mod watch;

pub use admission::{AdmissionRefusal, Admitted, TaskRequest, admit};
pub use config::{
    BacklogConfig, Config, ConfigError, DigestConfig, DispatchConfig, EXPLORE_KIND, GatesConfig,
    ItemsConfig, LayoutConfig, LayoutMode, LeadsConfig, NO_ORCHESTRATOR_ADDRESS,
    OrchestratorConfig, ProjectConfig, ProjectOverlay, REVIEW_KIND, ReviewsConfig, SILENT_KIND,
    UnsettledFallback, UpdateConfig, takes_integration,
};
pub use flags::{
    DecidedBy, FlagDecision, FlagPrompt, Flags, MergeRefusal, PlanMoment, PlannedReview,
    TableFacts, check_merge, strict_guarded,
};
pub use guard::{Decision, Verdict};
pub use lead::{
    QueueEntry, QueueKey, ShapeError, StatusFacts, TaskShape, TaskStatus, queue_order, status,
};
pub use lifecycle::{Refusal, SlotClaim, Step, TaskSnapshot, Trigger, apply};
pub use names::{
    LEGACY_ORCHESTRATOR_ADDRESS, NameError, ORCHESTRATOR_ADDRESS, ProjectName, Slug, TaskName,
    is_orchestrator_address, orchestrator_address,
};
pub use platform::Platform;
pub use vocabulary::{
    Actor, AskKind, AskState, ChecksState, CloseMode, Effort, FindingId, FindingVerdict, JobState,
    MachineMode, MergeMode, Mergeable, Model, NodeState, PermissionMode, PlaceKind, PrFacts,
    PullState, RecapKind, Resolution, ReviewDecision, ReviewOutcome, ReviewState, Role, RuleId,
    SessionState, Severity, TaskState, UnknownWord, UsageGroup, UsageRole, Words, join_words,
};
