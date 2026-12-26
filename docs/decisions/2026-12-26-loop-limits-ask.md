# 2026-12-26: a loop cannot loosen its own limits unattended (#1044)

The code and rules that hold a loop are default `[loop] ask_paths`. Choices the brief left open:

- **`LoopConfig` has a module of its own** (`core/src/loop_config.rs`), so that its defaults can be listed without holding
  every change of `config.rs`. `scripts/migration-line.sh` counts it as the config model, as before the move.
- **The list names the files that decide the hold, the stops and the release, not every caller of them.** So the reading of
  a GitHub pull request's files moved to `adapters/src/pr_files.rs`, apart from the often changed `git.rs`; the call into
  it stays in `git.rs`. `forge.rs` and `ops/standing.rs` are listed whole.
- **A stored goal `Off` still loads** (`LoopSpec::stored`): an older build could write one, and refusing it on read would
  break every read of that item and task. `loop off` ends such a loop.
- **`off` answered to `Loop goal` changes nothing.** It does not release the loop: the ask of a stopped loop has
  `Release the loop` for that.
