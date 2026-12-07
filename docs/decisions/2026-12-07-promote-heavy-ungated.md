# Promote `heavy-ungated` to Enforce

Done in backlog #178.

## Decision

`RuleId::HeavyUngated` is `Enforce` in `RuleId::mode`. A worker's bare `cargo build`, `test`, `clippy` or `bench`, or
bare `check.sh`, is refused; `headwork gate run cpu -- <command>` and `heavy.sh` pass.

## Evidence

`headwork shadow-report --since 7d` (2026-11-30 to 2026-12-07): 482 would-deny events of `heavy-ungated`, in 69 tasks, all
by the Bash tool. Every event whose command text is whole holds a bare heavy command; the 17 whose stored input is cut at
the front show gated and ungated commands side by side, and the hit is the ungated one cut off. `headwork rule test` with
a worker task allows the gated forms (a subshell, a redirect, a `cd ... &&` prefix) and denies the bare ones. No hit on a
render, a training run or a me-sim or me-studio script.

## Choices

- Tests that used `heavy-ungated` as the example of a logging rule use `ask-push`.
- The stale id #243 in the `mode` doc comment is gone with the rewrite; `heavy-ungated` is no longer listed there.
- Migration: none. A worker that still runs a bare build is now refused and told the gated form.
