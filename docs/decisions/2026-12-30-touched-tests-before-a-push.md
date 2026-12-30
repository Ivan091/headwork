# 2026-12-30: before a push, run the touched tests only

Before a push a worker runs `scripts/check.sh --quick` and only the tests of what the change touched, each through
`headwork gate run cpu --`. It runs no whole crate and no workspace here. GitHub's required `gate` runs every test that
builds on Linux before the merge. Two runs stay local: reproducing a failure GitHub reported (that test only), and the
touched tests of `#[cfg(windows)]` code, which the Linux gate only lints. `CLAUDE.md` ("Delivery") holds the rule.

Why: in the 7 days before 2026-12-30, 296 whole-crate `cargo test` runs held a cpu slot for 53 of headwork's 84 slot
hours, 3.7 runs per merged pull request, because `CLAUDE.md` asked for `cargo test -p <crate>` for every crate changed.
`gate.yml` already runs those tests on each pull request, free, with a median of about 9 minutes, and a ruleset refuses
the merge until it passes. The cost: a failure that only the wider run would have shown takes one more push.

Rejected (backlog #1131):

- All tests of the changed crates once, right before the push: catches more here, but keeps about a third of the cost.
- Keep the old rule and run the tests with cargo-nextest locally: no new risk, but the gain is not measured.
- A guard rule that logs or refuses whole-crate runs: more code, and a refusal would block the useful whole runs too.
  Text alone can be ignored; it is cheap to undo or to follow with a guard.

How to check: two weeks after the merge, count the `gate-released` cpu events of whole-crate `cargo test` over 7 days and
compare them with 296 runs and 53 hours.
