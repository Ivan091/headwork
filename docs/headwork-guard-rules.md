# Guard rules and their modes

Each hard rule has one mode, a constant in code: `RuleId::mode` (`crates/core/src/vocabulary.rs`). `Enforce` means a
deny blocks the call; `Log` means the hook logs a `would-deny` event and lets the call go ahead (`headwork shadow-report`
lists them by rule). Promoting a rule is a reviewed change to that table, backed by its `shadow-report` evidence, not a
config edit on each machine.

`[hooks] enforce` and `[hooks] enforce_rules` are retired keys (2026-12-11 and 2026-12-10): a config that sets them loads, is
stripped and warns once; every rule follows its mode in code (`docs/decisions/2026-12-11-retire-hooks-enforce.md`). The rules text keeps its
`{mode}` placeholder, filled with "enforced or only logged, rule by rule".

An enforced refusal blocks with exit code 2 and the reason on stderr. A refused `Stop`, whatever its rule, instead exits 0
with the reason as `hookSpecificOutput.additionalContext` when the running Claude Code is 2.1.163 or newer, which shows it
as "Stop hook says" and continues the turn; an older or unknown version keeps exit 2
(`docs/decisions/2026-12-23-stop-refusal-as-context.md`).

## Enforce

`ask-option-count`, `ask-recommended-first` (retired, never fires), `ask-changes-option`, `ask-review-file` (met by an open recorded pull request, which stands for the file: `docs/decisions/2026-12-11-review-preview-pr.md`),
`proposals-unstored` (an ask headed `Proposals` while no round the `proposals` tool stored waits for it), `proposals-options` (a `Proposals` ask whose options are not the three the tool returned), `worker-global-skill`, `worker-push-repo`, `worker-read-only`, `stop-plain-question` (not for the console, whose turns are the user's chat; it applies to the desk), `user-only`, `stop-unfinished`.
These are the rules the user's machine already enforced.

`stop-unfinished` lets a worker of an open task (working, in review or merged) end its turn only when
it is done (the `done` tool, or the close a `report done` runs at this stop), an ask of it or its task is open now (an
`AskUserQuestion`, or the headwork `await_input` tool, which opens a free-text ask of kind `input` and notifies the user), a live
`headwork wait` watches anything, or the cause it would sit quiet for is in the `wait` group of the quiet-worker table
(`core::quiet`, listed in `docs/quiet-workers.md`): a running job, background work (a start since the session began whose final
notification has not come, a subagent of the session that a `SendMessage` set running again included, or a shell `claude` runs
for it), a part that will wake it (`core::wake`, `docs/decisions/2026-12-24-a-part-that-wakes-its-lead.md`), a review under way,
a reviewer waiting on its lead, or an open ask of its review part. The gate reads the same facts as the tick stage `quiet`
(`ops::cause::stuck_facts`), so both pick the same cause. A turn-wide ask already answered, a `report blocked` and a user who
typed lately are no ways out. Review parts, `keep` tasks, the desk and the console are exempt; explorers and analyzers are
covered. Its refusal starts with the cause's own line from the table and names the ways out (leaving a pull request open only
when an open one is what the task waits on), any open part that will not wake it with the reason and the way out
(`review_resolve`, a message, `part_drop`) and, when one exists, the first target nothing watches with its `headwork wait` command
(what `stop-wait-unwatched` said before it was folded in). After
`MAX_BLOCKS` (3) refusals in a row the stop goes through. `stop-merged-not-done` is its refusal for a task whose pull
request merged and that has no unwatched target left, and is enforced with it
(`docs/decisions/2026-12-17-stop-gate-three-ways-out.md`,
`docs/decisions/2026-12-24-stop-gate-reads-the-quiet-table.md`).

`console-edit`, `console-git`, `console-build`, `console-delivery` and `console-admin` are enforced from the start, for the console
role only (`docs/decisions/2026-12-09-console-session.md`; the tools and the read-only CLI list are in `docs/internals.md`,
"Console tools"). They also cover the console's PowerShell and Read.

`desk-edit`, `desk-git`, `desk-build`, `desk-delivery` and `desk-admin` are enforced from the start, for the desk role only
(`docs/decisions/2026-12-11-desk-session.md`). The desk is open on the machine and closed on the projects:

- `desk-edit`: Edit or Write inside a configured project's main checkout or a task or helper worktree, on headwork's
  `state.db` (and its journal files). The scratchpad, `config.toml` and every other file are open.
- `desk-git`: a git write (commit, push, merge, rebase, reset, branch or tag writes, `worktree add`...) `gh pr create|merge` or `headwork wait --merge`
  in a project's folder, and a delivery skill (`commit`, `push`, `create-pr`, `contribute`, `ship`) run from one. Git reads are open.
  One write opens while the desk's newest prompt is one the user typed: `git [-C <dir>] pull --ff-only [-q] [origin [<default branch>]]`
  at the root of a project's main checkout, with no other option, no variable set on the line and no folder change the guard cannot follow (in
  PowerShell, none at all). A pull in a worktree stays refused.
- `desk-build`: a build tool, a heavy command or `headwork gate run` in a project's folder.
- `desk-delivery`: a project's delivery or worktree script (`scripts/ship.sh` and the like), wherever it runs.
- `desk-admin`: the headwork CLI beyond its read-only subcommands (fail closed, as the console's), so `park`, `resume`,
  `restart`, `update`, `release` (but `release --dry-run`), `tick --install`, `spawn`, `close` and the rest are the user's or go through the tools. The refusal names the matching tool.
  `headwork migrate apply` and `mark` (the installed binary, not `cargo run`) open while the newest prompt is one the user typed;
  otherwise the refusal says to let the user ask in the pane (`docs/decisions/2026-12-23-desk-machine-commands.md`). The console
  is refused them and pointed at the desk. `limit show` and `numbers` without `--record` are reads, open to both.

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
a line that changes `HEADWORK_HOME` for headwork (open only to a sandbox home; a text mention of it in a here-document body, or on a line whose only headwork commands are `headwork wait` or `headwork migrate check`, is not counted as a change, while a write in front of or exported before any of them still is, `docs/decisions/2026-12-11-worker-admin-heredocs.md`);
`headwork wait --merge` on a line that names `HEADWORK_HOME` at all, sandbox home or not;
any line that writes `HEADWORK_SESSION` or `HEADWORK_ROLE`, whatever its program (reads stay open in Bash); in
PowerShell any line that names one of the three; a shell fed from stdin on a line naming headwork; a launcher nested too
deep to read; and `powershell -EncodedCommand`. Over a sandbox home (`headwork dev init`) the rule opens two more
things, both only for a headwork command that assigns a literal sandbox `HEADWORK_HOME` in its own words: `headwork mcp`
runs (the binary serves it over the sandbox store with `--serve` and refuses the relay), and `HEADWORK_SESSION` may be
set, each write counted against the line's text so a second one, an `env -u`, an assignment in a `bash -c`, an `export`
or a command of assignments alone stays refused; `HEADWORK_ROLE` stays closed
(`docs/decisions/2026-12-06-sandbox-mcp.md`). `worker-hook-cli` refuses `headwork hook` run from a shell
(`docs/decisions/2026-12-04-role-from-the-store.md`).

### Commands behind reserved words

The shell reader takes a reserved word in front of a command as its program (`do headwork park` runs `do`), so most
rules do not see commands in loops and conditions, and those keep passing. The commands reserved for the user are the
exception: the guard reads past `if`, `then`, `elif`, `else`, `while`, `until`, `do` and `!`, and checks what stands there
against the project's `user_only` list (`user-only`) and the role's headwork CLI rule (`worker-admin` for its admin
commands, `console-admin`, `desk-admin`), with the same exceptions as outside a loop, an `Allow` of the user's included.
Function bodies and `case` arms were always read. The heads `for x in a b` and `case` run nothing, and a reserved
word as an argument (`echo do x`) is an argument (`docs/decisions/2026-12-24-default-branch-pushes-and-loops.md`).

## Log

| Rule | Note |
|---|---|
| `orchestrator-edit`, `orchestrator-git`, `orchestrator-build`, `orchestrator-delivery` | removed on 2026-12-08 with the orchestrator (`docs/decisions/2026-12-08-remove-orchestrator.md`) |
| `worker-edit-outside`, `worker-force-push`, `worker-fable`, `worker-long-job` | |
| `worker-default-branch` | a commit on the default branch, and a push that reaches it other than plainly: forced, deleting (`:master`, `--delete`), wide from the default branch (`--all`, `--tags`; from a task branch `--all` passes, as before, and `--mirror` and `--prune` are `worker-force-push`), with an option that takes a value (`-o`, `--repo`, `--receive-pack`), or to a remote other than `origin` whose repository the guard cannot tell, with or without a list of allowed repositories. A plain push (`git push origin master`, `git push origin HEAD:master`) is allowed in every project since 2026-12-24; branch, pull request and merge stay the way to deliver (`docs/decisions/2026-12-24-default-branch-pushes-and-loops.md`) |
| `reset-soft-moving` | refuses `git reset --soft` onto a remote-tracking ref (`origin/...`, `upstream/...`, `refs/remotes/...`, `@{u}`, `@{upstream}`); the squash target is the fork point, `git reset --soft "$(git merge-base HEAD origin/master)"` (`docs/decisions/2026-12-17-rollback-guard.md`) |
| `worker-backlog-cli` | `worker-backlog-cli` lets `headwork backlog list`, `show` and `output list` through for any item, and `output add <id>` only when `<id>` is the one item the worker's task is linked to (no linked item: refused); every other subcommand stays refused (`docs/decisions/2026-12-11-review-preview-pr.md`). It does not fire on a `headwork backlog` command that itself assigns `HEADWORK_HOME` only to literal sandbox homes, on a line whose every `HEADWORK_HOME` write is one (`docs/decisions/2026-12-06-sandbox-tick.md`); a bare `headwork backlog` on the same line still counts. |
| `stop-wait-unwatched` | retired 2026-12-17, folded into `stop-unfinished` as the hint naming the unwatched target (`docs/decisions/2026-12-17-stop-gate-three-ways-out.md`): the id still parses, nothing produces it |
| `reviewer-write`, `explore-write`, `explore-questions-unasked`, `review-unstarted`, `merge-ask-unanswered` | `headwork wait --merge` is a merge for all but the two `-unstarted`/`-unasked` ones, as `gh pr merge` is |
| `stop-reported-done` | `Enforce`; a worker that reported `done` and stops: the hook runs the checked close of the `done` tool (`begin_own_close`) and, when it refuses, denies the stop with the refusal (`docs/decisions/2026-12-11-report-done-closes.md`) |
| `merge-auto-deletes` | retired 2026-12-09 (one merge flow, `docs/decisions/2026-12-09-one-merge-flow.md`): the id still parses, nothing produces it |
| `merge-auto-comment` | `gh pr merge` or `headwork wait --merge` of a task on `merge: auto` while a comment of the user's on its pull requests has no `pr_reply`; a `Merge` answer releases it (epic #501, `docs/internals.md`, "PR comments") |
| `session-link-attribution` | `Enforce` from the start: a `git commit`, `gh pr create` or `gh pr edit` on a line (here-document bodies included) that carries `claude.ai/code/session_` or a `Claude-Session:` trailer; the harness reminder asks for it, the user's rules forbid attribution, and auto mode refuses the push as a sensitive leak. `-F` and `--body-file` contents are not read (backlog #915) |
| `pr-comment-raw` | `Enforce` since 2026-12-17: a worker's `gh pr comment`, `gh pr review`, or `gh api` call that posts a comment or resolves a review thread; `pr_reply` is the way (epic #501) |
| `release-raw` | `Enforce` from the start, for workers, the desk and the console, Bash and PowerShell: `gh workflow run` of `release.yml` or `release`, or the same dispatch through `gh api`, in the repository of `[update] project`; the `release` tool is the way. The repository is the one the line names (`-R`, `--repo`, `GH_REPO`), else the folder's: only a folder of another configured project clears it. `gh run watch`, `view` and `rerun` stay open (`docs/decisions/2026-12-22-release-on-the-users-word.md`) |
| `ask-push` | `Enforce` since 2026-12-18, the desk included; the refusal says how to load the deferred `PushNotification` (`docs/decisions/2026-12-18-settle-loudest-log-rules.md`) |
| `subagent-opus` | `Enforce` since 2026-12-19: an `Agent` or `Task` call on Opus without an `Opus because:` line in its prompt (`docs/decisions/2026-12-19-enforce-subagent-opus.md`) |
| `review-unfinished` | `Enforce` since 2026-12-18, once the notice parser recognised subagent hand-backs (`docs/decisions/2026-12-18-settle-loudest-log-rules.md`) |
| `worker-git-outside` | open decision: backlog #354 |
