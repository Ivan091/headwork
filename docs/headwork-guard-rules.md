# Guard rules and their modes

Each hard rule has one mode, a constant in code: `RuleId::mode` (`crates/core/src/vocabulary.rs`). `Enforce` means a
deny blocks the call; `Log` means the hook logs a `would-deny` event and lets the call go ahead (`headwork shadow-report`
lists them by rule). Promoting a rule is a reviewed change to that table, backed by its `shadow-report` evidence, not a
config edit on each machine.

The retired `[hooks] enforce` key is still read: on, every rule blocks even where its mode
is `Log`. `[hooks] enforce_rules` is a retired key (2026-12-10): ignored with one warning. The rules text keeps its
`{mode}` placeholder, filled with "enforced or only logged, rule by rule" (or "enforced" under `hooks.enforce`).

## Enforce

`ask-option-count`, `ask-recommended-first` (retired, never fires), `ask-changes-option`, `ask-review-file` (met by an open recorded pull request, which stands for the file: `docs/decisions/2026-12-11-review-preview-pr.md`),
`worker-global-skill`, `worker-push-repo`, `worker-read-only`, `stop-plain-question` (not for the console, whose turns are the user's chat; it applies to the desk), `user-only`, `stop-unfinished`.
These are the rules the user's machine already enforced.

`console-edit`, `console-git`, `console-build`, `console-delivery` and `console-admin` are enforced from the start, for the console
role only (`docs/decisions/2026-12-09-console-session.md`; the tools and the read-only CLI list are in `docs/internals.md`,
"Console tools"). They also cover the console's PowerShell and Read, and its dashboard writes and token reads, which are
reported as `console-admin`.

`desk-edit`, `desk-git`, `desk-build`, `desk-delivery` and `desk-admin` are enforced from the start, for the desk role only
(`docs/decisions/2026-12-11-desk-session.md`). The desk is open on the machine and closed on the projects:

- `desk-edit`: Edit or Write inside a configured project's main checkout or a task or helper worktree, on headwork's
  `state.db` (and its journal files) or on a dashboard token file. The scratchpad, `config.toml` and every other file are open.
- `desk-git`: a git write (commit, push, merge, rebase, reset, branch or tag writes, `worktree add`...) or `gh pr create|merge`
  in a project's folder, and a delivery skill (`commit`, `push`, `create-pr`, `contribute`, `ship`) run from one. Git reads are open.
- `desk-build`: a build tool, a heavy command or `headwork gate run` in a project's folder.
- `desk-delivery`: a project's delivery or worktree script (`scripts/ship.sh` and the like), wherever it runs.
- `desk-admin`: the headwork CLI beyond its read-only subcommands (fail closed, as the console's), so `park`, `resume`,
  `restart`, `update`, `tick --install`, `spawn`, `close` and the rest are the user's or go through the tools; the dashboard's
  write routes (`/api/desk` included) and token reads. The refusal names the matching tool.

The project's folders are the main checkouts of the configured projects and the recorded worktrees; a git, build or `gh`
command is judged by the folder it runs in (the working folder followed through `cd`, or `git -C`), and a folder the guard
cannot tell counts as a project's.

`stop-pr-comment` is enforced from the start: it is not a prohibition but the delivery of a comment of the user's on the task's pull request through the Stop hook's refusal; shadowed, the comment would never arrive (`docs/decisions/2026-12-09-pr-comment-delivery.md`).

`heavy-ungated` joined them with backlog #178 (`docs/decisions/2026-12-07-promote-heavy-ungated.md`). Since 2026-12-11 it
no longer refuses a worker's Bash line: the hook rewrites the whole line into `headwork gate run cpu -- bash -c '<line>'`
(single quotes escaped as `'\''`) and answers with `updatedInput` and no permission decision, so Claude Code still checks the
new command against the user's permission rules and the auto-mode classifier; a `heavy-rewritten` event keeps the old and
new command. A line already gated or run through `heavy.sh` is left alone, `check.sh --help` and `-h` are not heavy, and
where another rule denies the same line that deny wins. PowerShell lines keep the deny
(`docs/decisions/2026-12-11-heavy-rewrite.md`).

`worker-admin` and `worker-hook-cli` joined them with backlog #458 (M2, the role-forgery hole; the user's decision of
2026-12-04): `worker-admin` refuses the CLI commands that act outside a worker's task, `headwork mcp` among them, also behind a launcher
(`cmd /c`, `powershell -Command`, `Start-Process`, `iex`, `bash -lc`) or a wrapper (`nice`, `timeout`, `stdbuf`, ...);
a line that changes `HEADWORK_HOME` for headwork (open only on a line whose headwork commands are all `headwork dash`; a text mention of it in a here-document body, or on a line whose only headwork commands are `headwork wait` or `headwork migrate check`, is not counted as a change, while a write in front of or exported before any of them still is, `docs/decisions/2026-12-11-worker-admin-heredocs.md`);
any line that writes `HEADWORK_SESSION` or `HEADWORK_ROLE`, whatever its program (reads stay open in Bash); in
PowerShell any line that names one of the three; a shell fed from stdin on a line naming headwork; a launcher nested too
deep to read; and `powershell -EncodedCommand`. Over a sandbox home (`headwork dev init`) the rule opens two more
things, both only for a headwork command that assigns a literal sandbox `HEADWORK_HOME` in its own words: `headwork mcp`
runs (the binary serves it over the sandbox store with `--serve` and refuses the relay), and `HEADWORK_SESSION` may be
set, each write counted against the line's text so a second one, an `env -u`, an assignment in a `bash -c`, an `export`
or a command of assignments alone stays refused; `HEADWORK_ROLE` stays closed
(`docs/decisions/2026-12-06-sandbox-mcp.md`). `worker-hook-cli` refuses `headwork hook` run from a shell
(`docs/decisions/2026-12-04-role-from-the-store.md`).

## Log

| Rule | Note |
|---|---|
| `orchestrator-edit`, `orchestrator-git`, `orchestrator-build`, `orchestrator-delivery` | removed on 2026-12-08 with the orchestrator (`docs/decisions/2026-12-08-remove-orchestrator.md`) |
| `worker-edit-outside`, `worker-default-branch`, `worker-force-push`, `worker-fable`, `subagent-opus`, `worker-long-job` | |
| `worker-backlog-cli`, `worker-dash-write` | `worker-backlog-cli` lets `headwork backlog list`, `show` and `output list` through for any item, and `output add <id>` only when `<id>` is the one item the worker's task is linked to (no linked item: refused); every other subcommand stays refused (`docs/decisions/2026-12-11-review-preview-pr.md`). It does not fire on a `headwork backlog` command that itself assigns `HEADWORK_HOME` only to literal sandbox homes, on a line whose every `HEADWORK_HOME` write is one (`docs/decisions/2026-12-06-sandbox-tick.md`); a bare `headwork backlog` on the same line still counts. `worker-dash-write` lets a `headwork dash` (also `cargo run` with or without `--`) through only when a throwaway `HEADWORK_HOME` reaches that command: in front of it or a launcher of it, or set earlier in its own shell or an enclosing one; an assignment in front of another command, after the dash, in a pipeline, subshell or child shell, or undone by `unset`, `export -n`, `env -u` or `env -i` does not count (backlog #467, `docs/decisions/2026-12-07-dash-home-reach.md`) |
| `stop-merged-not-done` | `Log` mode, checked after the enforced `stop-unfinished`; tells a worker whose pull request merged and whose task has nothing left open (no job, part, review, wait or ask) to call `done`; `stop-wait-unwatched` no longer fires for a pull request the git host says merged (`docs/decisions/2026-12-09-tick-stage-modes-in-code.md`) |
| `stop-wait-unwatched` | `Log` mode; does not fire once the turn reported `done` or `blocked`, while background work waits for its notification (background `Bash`, `Monitor`, `Agent`), or while a lead waits on a part, its review part included (`docs/decisions/2026-12-11-stop-gate-exemptions.md`) |
| `reviewer-write`, `explore-write`, `explore-questions-unasked`, `review-unstarted`, `review-unfinished`, `merge-ask-unanswered` | |
| `stop-reported-done` | `Enforce`; a worker that reported `done` and stops: the hook runs the checked close of the `done` tool (`begin_own_close`) and, when it refuses, denies the stop with the refusal (`docs/decisions/2026-12-11-report-done-closes.md`) |
| `merge-auto-deletes` | retired 2026-12-09 (one merge flow, `docs/decisions/2026-12-09-one-merge-flow.md`): the id still parses, nothing produces it |
| `merge-auto-comment` | `gh pr merge` of a task on `merge: auto` while a comment of the user's on its pull requests has no `pr_reply`; a `Review` answer releases it (epic #501, `docs/internals.md`, "PR comments") |
| `pr-comment-raw` | a worker's `gh pr comment`, `gh pr review`, or `gh api` call that posts a comment or resolves a review thread; `pr_reply` is the way (epic #501) |
| `ask-push` | open decision: backlog #178 |
| `worker-git-outside` | open decision: backlog #354 |
