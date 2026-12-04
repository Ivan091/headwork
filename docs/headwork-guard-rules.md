# Guard rules and their modes

Each hard rule has one mode, a constant in code: `RuleId::mode` (`crates/core/src/vocabulary.rs`). `Enforce` means a
deny blocks the call; `Log` means the hook logs a `would-deny` event and lets the call go ahead (`headwork shadow-report`
lists them by rule). Promoting a rule is a reviewed change to that table, backed by its `shadow-report` evidence, not a
config edit on each machine.

The retired `[hooks] enforce_rules` and `[hooks] enforce` keys are still read: a rule they name blocks even where its mode
is `Log`. The config warning lists the entries that are now redundant, so they can be dropped. The rules text keeps its
`{mode}` placeholder, filled with "enforced or only logged, rule by rule" (or "enforced" under `hooks.enforce`).

## Enforce

`ask-option-count`, `ask-recommended-first` (retired, never fires), `ask-changes-option`, `ask-review-file`,
`worker-global-skill`, `worker-push-repo`, `worker-read-only`, `stop-plain-question`, `user-only`, `stop-unfinished`.
These are the rules the user's machine already enforced.

## Log

| Rule | Note |
|---|---|
| `orchestrator-edit`, `orchestrator-git`, `orchestrator-build`, `orchestrator-delivery` | go with the orchestrator-only rules of #223 |
| `worker-edit-outside`, `worker-default-branch`, `worker-force-push`, `worker-fable`, `subagent-opus`, `worker-long-job` | |
| `worker-backlog-cli`, `worker-hook-cli`, `worker-dash-write`, `worker-admin` | `worker-admin` must be enforced before #458 (M2) |
| `stop-wait-unwatched`, `reviewer-write`, `explore-write`, `explore-questions-unasked`, `review-unstarted`, `review-unfinished`, `epic-merge-hold`, `merge-ask-unanswered` | |
| `merge-auto-deletes` | open decision: backlog #243 (level-3 auto-merge guard); level 3 stays `ask` until it is enforced |
| `ask-push` | open decision: backlog #178 |
| `worker-git-outside` | open decision: backlog #354 |
| `heavy-ungated` | open decision: backlog #178 and #354; most hits are quick commands, tune before enforcing |
