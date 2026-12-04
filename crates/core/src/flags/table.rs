//! The flag table: the model, effort, review level, close mode and merge mode of every start whose plan or spawn leaves
//! a flag out (`docs/decisions/2026-12-04-flag-table.md`, backlog #367).
//!
//! A plan or a spawn that names a flag keeps it; this table fills only the flags left out, so a ticket the analyzer never
//! planned and a field the user left empty start the same way everywhere.

use crate::config::{EXPLORE_KIND, ModelsConfig, REVIEW_KIND, SILENT_KIND};
use crate::flags::{MergeRefusal, check_merge};
use crate::lifecycle::MergePolicy;
use crate::review::Level;
use crate::vocabulary::{CloseMode, Effort, MergeMode, Model};

/// The reason a flag decision records when the table, not a plan or the user, planned the review.
pub const TABLE_REASON: &str = "the flag table's default";

/// What the table reads about the project and the start, besides the task kind and the planned review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableFacts<'a> {
    /// The machine's models: the configured model of a kind and the default.
    pub models: &'a ModelsConfig,
    /// The models the project allows.
    pub allowed: &'a [Model],
    /// The kind runs only in the project's main checkout, an operational task with nothing to review.
    pub main_only: bool,
    /// What decides the merge mode.
    pub merge: MergeFacts,
}

/// The facts about a start, besides its review, that decide its merge mode and whether a named `merge: auto` may stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "four independent facts check_merge and the table read, not a state machine"
)]
pub struct MergeFacts {
    /// Who merges the project's pull requests.
    pub policy: MergePolicy,
    /// The task has `allow_ask` commands (publishing, uploads, releases).
    pub allow_asks: bool,
    /// Level-3 work may merge unasked ([`crate::flags::strict_guarded`]).
    pub strict_guarded: bool,
    /// The kind is one of the project's `done_check` kinds, whose result the user judges before it merges.
    pub done_check: bool,
    /// A planned review can start: reviews and leads are enabled and the task is not a part. Without it a planned
    /// review is never requested, so nothing vets a merge the table would make `auto`.
    pub reviews_run: bool,
}

impl MergeFacts {
    /// Why `mode` may not stand for `review` with these facts.
    #[must_use]
    pub const fn refusal(self, mode: MergeMode, review: Option<Level>) -> Option<MergeRefusal> {
        match check_merge(
            mode,
            self.policy,
            review,
            self.allow_asks,
            self.strict_guarded,
        ) {
            Ok(()) => None,
            Err(refusal) => Some(refusal),
        }
    }

    /// The merge mode of a start from a plan: the replaced task's mode `kept` (a respawn keeps what the user or the hook
    /// set), else the `planned` one, when `check_merge` lets it stand for `review`, else [`Self::unnamed_mode`]; with the
    /// refusal when a named mode was dropped, for a `flags-refused` event.
    #[must_use]
    pub const fn planned_merge(
        self,
        kept: Option<MergeMode>,
        planned: Option<MergeMode>,
        review: Option<Level>,
    ) -> (MergeMode, Option<MergeRefusal>) {
        let named = match kept {
            Some(mode) => Some(mode),
            None => planned,
        };
        match named {
            Some(mode) => match self.refusal(mode, review) {
                None => (mode, None),
                Some(refusal) => (self.unnamed_mode(review), Some(refusal)),
            },
            None => (self.unnamed_mode(review), None),
        }
    }

    /// The merge mode of a start that names none: [`default_merge`].
    #[must_use]
    pub const fn unnamed_mode(self, review: Option<Level>) -> MergeMode {
        default_merge(review, self)
    }
}

/// The flags of one start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flags {
    /// The model the session runs.
    pub model: Model,
    /// The effort, when the table names one; absent, the session runs the effort its settings give the model (medium
    /// unless the user's settings say otherwise).
    pub effort: Option<Effort>,
    /// The planned review level; none for level 0.
    pub review: Option<Level>,
    /// How the task closes.
    pub close: CloseMode,
    /// Whether the worker merges its own pull request.
    pub merge: MergeMode,
}

/// The flags of a start of `kind` whose plan names `review` (`Some(None)` for level 0) or no review at all (`None`).
///
/// - review: the planned level, else [`default_review`] where reviews run, else none;
/// - model: the kind's configured model, else Opus for `explore` and level-3 work when it is allowed, else the default
///   model; Haiku is never picked unless configured;
/// - effort: high at level 3, else the session's own;
/// - close: silent for `silent`, `explore` and `review` kinds, else closes when clean;
/// - merge: [`default_merge`].
#[must_use]
pub fn defaults(kind: &str, review: Option<Option<Level>>, facts: &TableFacts<'_>) -> Flags {
    let review = review.unwrap_or_else(|| {
        if facts.merge.reviews_run {
            default_review(kind, facts.main_only)
        } else {
            None
        }
    });
    Flags {
        model: default_model(kind, review, facts.models, facts.allowed),
        effort: default_effort(review),
        review,
        close: default_close(kind),
        merge: default_merge(review, facts.merge),
    }
}

/// The review level of a start whose plan names none: none for a kind that changes no code (`explore`, `silent`,
/// `review`) and for a main-only kind, else level 1.
#[must_use]
pub fn default_review(kind: &str, main_only: bool) -> Option<Level> {
    if main_only || quiet_kind(kind) {
        None
    } else {
        Some(Level::Light)
    }
}

/// The model of a start of `kind` at `review` that names none.
///
/// The kind's configured model, else Opus for `explore` and level-3 work, else the default; a pick the project does not
/// allow falls back to the default model, else the first model the project allows, so the table never names a model
/// admission refuses. An empty `allowed` allows every model.
#[must_use]
pub fn default_model(
    kind: &str,
    review: Option<Level>,
    models: &ModelsConfig,
    allowed: &[Model],
) -> Model {
    let allows = |model: Model| allowed.is_empty() || allowed.contains(&model);
    let pick = if !models.by_kind.contains_key(kind) && review == Some(Level::Strict) {
        Model::Opus
    } else {
        models.for_kind(kind)
    };
    if allows(pick) {
        pick
    } else if allows(models.default) {
        models.default
    } else {
        allowed.first().copied().unwrap_or(models.default)
    }
}

/// The effort of a start at `review` that names none: high at level 3, else none, so the session's settings decide.
#[must_use]
pub const fn default_effort(review: Option<Level>) -> Option<Effort> {
    match review {
        Some(Level::Strict) => Some(Effort::High),
        Some(Level::Light | Level::Standard) | None => None,
    }
}

/// The close mode of a start of `kind` that names none: silent for `silent`, `explore` and `review`, else closes when
/// clean.
#[must_use]
pub fn default_close(kind: &str) -> CloseMode {
    if kind == REVIEW_KIND {
        CloseMode::Silent
    } else {
        CloseMode::default_for(kind)
    }
}

/// The merge mode of a start at `review` that names none.
///
/// `auto` at level 1 or 2 when `check_merge` lets it stand and the kind is not a `done_check` kind, else `ask`. A review
/// that cannot start (`reviews_run` false) counts as none. Level-3 work never takes `auto` from the table.
#[must_use]
pub const fn default_merge(review: Option<Level>, facts: MergeFacts) -> MergeMode {
    let light = matches!(review, Some(Level::Light | Level::Standard));
    if light
        && facts.reviews_run
        && !facts.done_check
        && facts.refusal(MergeMode::Auto, review).is_none()
    {
        MergeMode::Auto
    } else {
        MergeMode::Ask
    }
}

fn quiet_kind(kind: &str) -> bool {
    kind == EXPLORE_KIND || kind == SILENT_KIND || kind == REVIEW_KIND
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: MergeFacts = MergeFacts {
        policy: MergePolicy::Deliver,
        allow_asks: false,
        strict_guarded: false,
        done_check: false,
        reviews_run: true,
    };

    fn facts(models: &ModelsConfig) -> TableFacts<'_> {
        TableFacts {
            models,
            allowed: Model::ALL,
            main_only: false,
            merge: PLAIN,
        }
    }

    #[test]
    fn unplanned_code_work_gets_a_light_review_sonnet_and_merges_unasked() {
        let models = ModelsConfig::default();
        let flags = defaults("code", None, &facts(&models));
        assert_eq!(
            flags,
            Flags {
                model: Model::Sonnet,
                effort: None,
                review: Some(Level::Light),
                close: CloseMode::AutoWhenClean,
                merge: MergeMode::Auto,
            },
            "the table row of plain code work"
        );
    }

    #[test]
    fn the_review_row_follows_the_kind_and_the_plan() {
        let table = [
            ("code", false, None, Some(Level::Light)),
            ("explore", false, None, None),
            ("silent", false, None, None),
            ("review", false, None, None),
            ("release", true, None, None),
            ("code", false, Some(None), None),
            (
                "explore",
                false,
                Some(Some(Level::Standard)),
                Some(Level::Standard),
            ),
        ];
        let models = ModelsConfig::default();
        for (kind, main_only, planned, expected) in table {
            let facts = TableFacts {
                main_only,
                ..facts(&models)
            };
            assert_eq!(
                defaults(kind, planned, &facts).review,
                expected,
                "{kind} main_only={main_only} planned={planned:?}"
            );
        }
    }

    #[test]
    fn the_model_row_picks_opus_for_explore_and_level_three_only() {
        let mut models = ModelsConfig::default();
        let table = [
            ("code", None, Model::Sonnet),
            ("code", Some(Level::Standard), Model::Sonnet),
            ("code", Some(Level::Strict), Model::Opus),
            ("explore", None, Model::Opus),
        ];
        for (kind, review, expected) in table {
            assert_eq!(
                default_model(kind, review, &models, Model::ALL),
                expected,
                "{kind} {review:?}"
            );
        }
        models.by_kind.insert("silent".to_owned(), Model::Haiku);
        assert_eq!(
            default_model("silent", Some(Level::Strict), &models, Model::ALL),
            Model::Haiku,
            "a configured kind model wins"
        );
        assert_eq!(
            default_model(
                "code",
                Some(Level::Strict),
                &models,
                &[Model::Sonnet, Model::Haiku]
            ),
            Model::Sonnet,
            "Opus not allowed"
        );
        assert_eq!(
            default_model("explore", None, &models, &[Model::Sonnet]),
            Model::Sonnet,
            "explore falls back where the project allows no Opus"
        );
        assert_eq!(
            default_model("code", None, &models, &[Model::Haiku]),
            Model::Haiku,
            "the first allowed model when the default is not allowed"
        );
    }

    #[test]
    fn rows_combine_and_reviews_that_cannot_start_plan_none() {
        let mut models = ModelsConfig::default();
        let plain = facts(&models);
        let explore = defaults("explore", Some(Some(Level::Strict)), &plain);
        assert_eq!(
            (explore.model, explore.effort, explore.close, explore.merge),
            (
                Model::Opus,
                Some(Effort::High),
                CloseMode::Silent,
                MergeMode::Ask
            ),
            "explore at level 3"
        );
        let main_only = defaults(
            "release",
            Some(Some(Level::Standard)),
            &TableFacts {
                main_only: true,
                ..plain
            },
        );
        assert_eq!(
            (main_only.review, main_only.merge),
            (Some(Level::Standard), MergeMode::Auto),
            "a planned review beats the main-only row"
        );
        let off = TableFacts {
            merge: MergeFacts {
                reviews_run: false,
                ..PLAIN
            },
            ..plain
        };
        let unplanned = defaults("code", None, &off);
        assert_eq!(
            (unplanned.review, unplanned.merge),
            (None, MergeMode::Ask),
            "no review is planned where none can start"
        );
        assert_eq!(
            defaults("code", Some(Some(Level::Light)), &off).merge,
            MergeMode::Ask,
            "a planned review that cannot start does not vet a merge"
        );
        models.by_kind.insert("render".to_owned(), Model::Haiku);
        let render = defaults("render", Some(Some(Level::Strict)), &facts(&models));
        assert_eq!(
            (render.model, render.effort),
            (Model::Haiku, Some(Effort::High)),
            "a configured kind model with level 3"
        );
    }

    #[test]
    fn the_effort_row_is_high_only_at_level_three() {
        assert_eq!(default_effort(None), None, "no review");
        assert_eq!(default_effort(Some(Level::Light)), None, "level 1");
        assert_eq!(default_effort(Some(Level::Standard)), None, "level 2");
        assert_eq!(
            default_effort(Some(Level::Strict)),
            Some(Effort::High),
            "level 3"
        );
    }

    #[test]
    fn the_close_row_is_silent_for_quiet_kinds() {
        assert_eq!(default_close("code"), CloseMode::AutoWhenClean, "code");
        assert_eq!(default_close("explore"), CloseMode::Silent, "explore");
        assert_eq!(default_close("silent"), CloseMode::Silent, "silent");
        assert_eq!(default_close("review"), CloseMode::Silent, "review");
    }

    #[test]
    fn the_merge_row_asks_unless_a_light_review_vets_a_plain_merge() {
        let plain = PLAIN;
        let table = [
            (None, plain, MergeMode::Ask),
            (Some(Level::Light), plain, MergeMode::Auto),
            (Some(Level::Standard), plain, MergeMode::Auto),
            (Some(Level::Strict), plain, MergeMode::Ask),
            (
                Some(Level::Strict),
                MergeFacts {
                    strict_guarded: true,
                    ..plain
                },
                MergeMode::Ask,
            ),
            (
                Some(Level::Light),
                MergeFacts {
                    done_check: true,
                    ..plain
                },
                MergeMode::Ask,
            ),
            (
                Some(Level::Light),
                MergeFacts {
                    reviews_run: false,
                    ..plain
                },
                MergeMode::Ask,
            ),
            (
                Some(Level::Light),
                MergeFacts {
                    allow_asks: true,
                    ..plain
                },
                MergeMode::Ask,
            ),
            (
                Some(Level::Light),
                MergeFacts {
                    policy: MergePolicy::Human,
                    ..plain
                },
                MergeMode::Ask,
            ),
        ];
        for (review, facts, expected) in table {
            assert_eq!(
                default_merge(review, facts),
                expected,
                "{review:?} {facts:?}"
            );
        }
    }
}
