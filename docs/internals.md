# headwork internals

The per-feature detail that used to follow the layout tree in `CLAUDE.md`, unchanged: the MCP server, close and exit
ladders, leads, review flows, explorations, the delivery policy, migration notes, the
backlog, gates, jobs, park and resume hooks, and token usage.

The MCP server (`headwork mcp`, `ops/mcp.rs`) offers the worker tools (the orchestrator's tools went with the orchestrator on 2026-12-08; an explorer, a worker of kind `explore`, and a lead also get `backlog_add`; every role gets `backlog_list`) (board, inbox, item_show, item_output_add, item_output_show, item_output_list, migrate_list, report, done (with `outcome` `done` or `partial`), pr_reply, recap, item_block, item_unblock, loop_cycle (a task with a loop only), await_input, job_start,
job_register, job_status, job_stop, job_forget, helper_tab, worktree_add, and for a lead part_spawn and part_drop; an epic explorer also gets plan_list, plan_add, plan_edit, plan_depend, plan_undepend, plan_cancel and plan_finish, and an
item's analyzer analysis_brief, analysis_split and analysis_finish) by the session's identity. A lead's or part's board and inbox show only the lead and its parts; a lead's rules add `rules/lead.md`, and `{parent}` in `rules/worker.md` names a part's lead (L3, `docs/leads.md`). `headwork mcp` itself is a relay (`ops/relay.rs`) over
`headwork mcp --serve`, replaced when a new build is installed; every build must keep accepting `mcp --serve`. Hot
reload (`ops/install.rs`, `ops/reload.rs`, `headwork exited`) is described in `docs/hot-reload.md`.
Milestone 5 is the tick (`ops/tick.rs`, pure decisions in
`core/src/watch.rs`, its memory in migration 0004). Every path that ends a live `claude` climbs the exit ladder first
and kills only after its last step, so Claude Code archives the Remote Control session and it leaves the Claude app's
list (`docs/decisions/2026-11-27-exit-every-end-path.md`): the steps are `core/src/exit.rs`, the typing and waiting
`ops/exit.rs` (several sessions in one pass), each step waits up to `exit_grace_s` (0 asks nothing). While it waits,
from 1 s after the step and about once a second, it reads each pane still running, and a pane showing Claude Code's
"Background work is running" dialog with "Exit and stop tasks" selected gets one Enter for that step
(`core/src/watch.rs` `exit_confirm`, `docs/decisions/2026-12-26-answer-background-work-dialog.md`). From
outside (`close`, the tick's spawn timeout, merged grace and leftover processes, park's workers, resume's restored panes,
a `finish` that meets a live `claude`): Escape, Ctrl+U and `/exit` twice, then Ctrl+C twice (an open `AskUserQuestion`
dialog would take a bare Enter as an answer, and a running turn would hold `/exit` back). The session's own (`done`
during its call, before the answer is written, since Claude acts on `/exit` during an MCP call at once; the detached
closer, after its command is gone): a plain `/exit` first, then the
same. A self-close through `headwork close <own name>` runs inside its own Bash call, so it only moves the task to
closing and starts a detached `headwork self-exit --task <id> --session <id> --after <its pid>` (hidden; every build
keeps accepting it) that waits for the command to be gone, climbs the ladder and ends `claude` only if it stays; the
launcher's hand-off finishes the close as before, and the command exits 0. Its caller runs no queue (the finisher
does). Events: `exit-asked` (`attempt`, `step`, `mode`), `exit-confirmed` (the same), `exit-ignored` (and `screen`, the
pane's last 15 non-blank lines, at most 2000 characters; recaps leave it out), `exit-unasked`, `closer`. A close
that finds the claim held waits up to two minutes for that finisher and reports how it ended. A closed task's waiting
asks are superseded, at close and by the tick. An ask whose session ended or is gone is superseded with the reason `session-lost` (no loss in the digest): by `ops/lost.rs` when it marks the loss (the question goes into the interrupted recap as `- ask this again after the resume: ...`), by `resume_task` before the new session starts, and by a tick sweep (`Store::supersede_dead_session_asks`, dead sessions that are not the task's newest; topic asks stay). `headwork answer` refuses an ask of a live or starting session and takes one of an ended or gone session, saying the session is gone. The stuck finding, the digest and `ask-stale` skip such asks; the close guard `has_waiting_ask` stays strict. A running task whose session ended or whose launcher is gone
becomes `interrupted` through `ops/lost.rs`, called by the `SessionEnd` hook, `board` and the tick alike.
A worker that sends `report` status `done` and never calls `done` is closed two ways (`docs/decisions/2026-12-11-report-done-closes.md`):
the `Stop` hook (`ops/hook.rs`, `closes_on_stop` in `core/src/guard/stop.rs`) runs the checked close `begin_own_close` for a working
task with no ask, job, part, wait or open review when the stop would otherwise be allowed, and on a refusal denies the stop with the
`Enforce` rule `stop-reported-done` ("you reported done: call the headwork `done` tool" plus the refusal), under the usual `MAX_BLOCKS`
escape; and the tick stage `reported_done` closes through the same checked close a working task whose newest report is `done` (no
prompt since), with no open pull request or review, idle with no tool in flight for `[watch] merged_grace_min` (finding
`reported-done`; a refusal stands as `reported-idle:<task>` with its reason). The stage acts
(`TickStage::ReportedDone`).
A task's session opens one way (`ops/open.rs`, `docs/decisions/2026-12-25-one-way-to-open-a-task.md`): the queue start, the
tick's further tries, `resume`, the automatic resume, the relaunch for a pull request comment and `backlog retry` on an interrupted task
all call it, each under its own conditions. It passes the newest recap whenever the task has one, or was ever lost or parked. An
error from the host, the launcher or a `claude` that exits before `SessionStart` decides nothing: it is logged as `launch-error`, the
task stays `spawning` and the caller sees `unconfirmed`. The worktree is made first, before the session is
recorded: one that cannot be made, or is gone, fails the task at once, and a start that records no session within 10 minutes
fails without another try. The one test is whether the session, once recorded, starts in time. The tick stage `starts` gives a start three tries (`core::watch::START_TRIES`),
which may stay without a sign of life for `[watch] spawn_timeout_s` (120), twice and four times that. The signs are the session recorded, an answer of the host
(its workspace, the pane placed, a `launch-error`) and the launcher started (`Store::start_silent_s`), so neither a slow host nor a launcher that comes up
late uses up the time. When a try is over the stage ends the processes,
the recorded pane and any pane with the task's label, waits until they are gone, logs `launch-retry` and opens the task again
(finding `launch-retry`, counted in the digest). After the third the task is `failed` (`spawn-timed-out`) and the user is asked, about 14 minutes after
the start (`docs/decisions/2026-12-26-starts-survive-a-busy-machine.md`). A further try waits, unused, while
dispatch is paused, the machine is not in normal mode, a part's lead is not back, the host cannot run or the task's Zellij session
is hidden; a user who declined the folder trust prompt gets no further try. `headwork launch` refuses a second live session of a task
(`duplicate-launch-refused`) and a session that is no longer the newest (`late-launch-refused`), and `SessionStart` accepts only
the newest.
Tick stage `auto_resumes`, at any hour: while the machine is in normal mode (checked again before each task), an `interrupted`
task whose newest interrupt came from `process-lost` is resumed as a crash resume does (`ops::resume::resume_interrupted`) 60 s
after it became interrupted, unless it was lost within an hour of its last reopening, whoever reopened it: then the user is asked (`tick::reopening`; a reviewer whose review is open is reopened also when its session ended by itself, and its review fails instead of a question; event `auto-resume` with the `outcome`, finding `auto-resume`, counted in the digest).
An interrupted task whose session ended by itself is closed by the same stage when its work is finished (merged, or reported `done` with no pull request open): `close::begin_ended_close` makes every check of the task's own close first, then moves it by `close-ended` to the state before and on to `closing`.
The stage `needs_you` (`ops/tick/needs_you.rs`, core `needs_you`) runs last in a full pass. It derives at most one trouble per task from the store and what the pass could not close, and keeps one `asks` row open for it with the topic `needs-you:<reason>:<mark>`; the mark is the id of the transition the task is stuck in, or the ids of the `tick-error` findings, so one situation is asked about once and a new one again. A question about a whole stage lists every finding it covers and stands until the last of them is over. Who settles a refused close is decided in one place (`needs_you::settled_by`): what ends by itself is waited for, a failed look is a tick error, and the rest is asked about. `has_waiting_ask` leaves these asks out, so none holds a close. `ops/needs_you.rs` carries the answer out; one that fails puts the ask back (`ask-restored`). What the user sees: `docs/operations.md`, "Questions of headwork's own".
`headwork_core::config::ResumeOccasion::resumes_after_crash` decides it: `Tick` resumes a crash-lost task, `Logon` leaves it to the user (one core function; the old `resume_after_crash` key is retired). The desk's `backlog_retry` revives such a task at once (`docs/backlog.md`, section 15) and logs the same `auto-resume` event. A close, a park and the tick's pane checks use a recorded surface only while the host shows no other task's label there (`close::foreign_label`; otherwise `stale-place-skipped`), recording a place clears it from every session that is not starting or live, and a Zellij session reset forgets the gone sessions' places in it (`docs/decisions/2026-12-19-stale-surface-closes-another.md`). A task with no free
room (`Refusal::is_room`) is left silently, with no event, and tried again on a later tick; a task with no interrupted transition counts
as settled. Leads come before parts; a part whose lead is not back is skipped without an event and tried again later.
The launcher's exit report decides who ended a session (`headwork_core::exit_verdict::ExitVerdict`): exit code 0 or a last `SessionEnd` reason of `prompt_input_exit` or `logout` is the user's exit (session `ended`, not resumed); anything else (a pane or Zellij session killed under `claude`, a crash, reasons such as `other`, `clear`, `resume`) leaves the session `gone`. For a running task `launch::exited` then goes through `lost::mark` (interrupted recap, asks superseded, a deleted Zellij session named), and when at least two tasks went `process-lost` within 10 s it logs a `machine-loss` with cause `launchers-lost`, which the jobs read. Decision: `docs/decisions/2026-12-17-host-kill-is-lost.md`.
A task may deliver in several pull requests: close and the tick find them through one lookup (`ops/prs.rs`: recorded
URLs, the stored branch, the branch checked out; a pull request opened before the task, such as a teammate's, is adopted by `report` with `pr`, `docs/decisions/2026-12-16-adopt-pr-by-report.md`; the `report` reply notes a pull request URL only in `links`), a later pull request takes a `merged` task back to `in_review`, and
`finish` takes a close claim (`<home>/closing/<id>.lock`) so two finishers never run one close; `headwork clean` deletes the lock files of closed tasks that no finisher holds
(`locks` in its report, `docs/decisions/2026-11-29-clean-sweeps-close-locks.md`).
While it runs a claimed close keeps its step and that step's start in `<home>/closing/<id>.step` (`ops/close_steps.rs`); a
finisher that finds the claim held names them in `close-claimed` (`step`, `for_s`) and in its report ("another finisher is
closing this task: removing the worktree, for 42 s"). The file goes with the claim; a missing or unreadable one, or one
older than the claim, is ignored, and `clean` sweeps a left one with the lock. A claimed close that took over 10 s, the
`finish` wait for the launcher included, logs `close-slow` with each step's milliseconds and the total, also when it ended
refused, pending or with an error. Git Bash's `ps` is ended after 10 s and its table then counts as unread
(`docs/decisions/2026-12-27-close-records-its-step.md`).
A lead gets helper worktrees for its parts from the worker tool `worktree_add` (`ops/helpers.rs`, migration 0012): made by
the project's `worktree_new` at `worktree_path` with the part's slug, writable for the task, removed at close (one that
holds work stays and is logged). A worktree a worker makes itself with `git worktree add` is recorded the same way by the
`PostToolUse` hook once the command succeeds (`core/src/guard/worktree_add.rs`, `ops/helpers.rs` `record_self_made`; only
a linked worktree no row holds), so edits and git there pass `worker-edit-outside` and `worker-git-outside`
(`docs/decisions/2026-11-27-self-made-worktrees.md`). Workers may also write `<main>/.claude/worktrees` (subagent
worktrees), fast-forward the main checkout with `git pull --ff-only` or `git merge --ff-only origin/<branch>` and run `git worktree add` and `git worktree prune`
there; the guard rule `worker-force-push` refuses a plain force and an unreadable or wide lease push, and lets a lease
rewrite any branch but a default one (`docs/headwork-guard-rules.md`, "Enforce"); `install = true` on a project lets its workers run
`headwork install` and a plain `headwork update` (`--dry-run`, `--wait`, `--json`, never `--to`). The project keys
`heavy_slots` and `heavy_gate` were retired and are now unknown-key errors; `[gates]` sets the machine-wide slots. Later retired
keys are stripped by the `RETIRED_KEYS` table in `core/src/config.rs` and reported once per config hash (see "Retired config keys"
in `docs/operations.md`);
`hooks.orchestrator_writable` and `hooks.orchestrator_repos` are retired keys (ignored with one warning). A worker may write paths outside its folder only
when granted (`core/src/guard/grants.rs`): its project's `extra_writable = [{ path, kinds }]` for its task kind, and
under `[hooks] brief_writable` the files its brief lists on a `Writes:` line; in their repository it may then `add`,
`rm`, `commit`, `push` (no force) and `pull` those paths only, whatever the branch.
A worktree removal that failed transiently (a file lock) backs off 1, 2, 4, 8 and 16
minutes (`core/src/removal.rs`, counts in `worktrees`, migration 0024); any other refusal, and the sixth transient
failure, make the tick decide keep or delete itself, never asking (`docs/decisions/2026-12-03-tick-decides-worktree-keep-delete.md`): a branch the
main checkout or its upstream contains, with nothing uncommitted, is deleted; any other worktree is tagged `backup/<slug>`, kept (`worktree-kept`) and raised as
a finding; an ask an older build left is still carried out when answered;
`close --force` and a user's `headwork clean` try at once (`RemovalMode::Now`), and a close still backing off skips
its transition (`docs/decisions/2026-11-25-worktree-removal-backoff.md`).
Every built-in `git worktree remove` (a task's, a helper's, a review's, `headwork clean`'s, the fallback after a failed script)
goes through one function in `adapters/src/worktree.rs`. When git stops halfway (a held file, or ended at its timeout), headwork deletes the rest of
the folder, never following links, only if git listed the worktree just before the call and no longer lists it after the
failure. For a task's worktree, what cannot be deleted yet backs off like a transient failure, and a later try deletes only
while no file left has changed since the last one began. A helper worktree is not tried again by the close: it is logged
`helper-worktree-refused`, recorded `kept` for the stage `kept_worktrees` (below), and the close goes on. What a project's own remove script leaves is never
deleted this way (`docs/decisions/2026-12-26-one-half-removal-for-every-worktree.md`). A folder
git does not list that holds files is never deleted by a close otherwise: it is kept, the close finishes, and the stage
`kept_worktrees` (below) deletes it once nothing in it differs from its commit. One holding only a `.git`
file whose `gitdir:` target is gone counts as empty (`docs/decisions/2026-12-26-half-removed-worktrees.md`).
A worktree recorded `kept` whose task is closed is settled by `ops/kept.rs::settle` (pure decisions in `core/src/kept.rs`, git
work in `adapters/src/worktree/kept.rs`), called by the slow tick stage `kept_worktrees` at most once a day per folder
(`worktrees.removal_last_at`) and by `headwork clean` at once. It tags the checked-out commit `backup/<slug>`, or saves
uncommitted files as a commit tagged `backup/<slug>-work`, then removes the folder; a folder git forgot goes only when it equals
a backup or branch commit. What is uncertain, over 100 MB, in use or answered `Keep` in an older `worktree` ask stays. Events: `kept-worktree-removed`,
`kept-worktree-left`. Every full pass the stage raises `worktree-refused` for each kept folder that exists and sweeps the rest,
so the finding clears whoever removed the folder; a failed try is told once (`finding-told`). Over a sandbox it does nothing
(`docs/decisions/2026-12-29-kept-worktrees-saved-and-removed.md`).
The `ask-push` rule counts a `PushNotification` recorded at `PreToolUse` (event `tool-pre`) only for a short grace
(`PRE_ONLY_GRACE_SECS`, 5 s: the same batch of tool calls), a completed one (`tool-used`) when it came since the turn's
prompt and no more than 600 s ago, and an identical re-ask within 120 s of its deny is not logged again. An ask that
finds no push looks again every 50 ms for up to `push_settle_ms` (2000, at most 5000) before it is refused, since the
`PreToolUse` hooks of one tool batch run at once (`docs/decisions/2026-12-01-ask-push-settle.md`).
An ask whose first question is headed `Merge` (or the old `Review`) (`core/src/guard/ask.rs::is_review_header`, the one test for the stored kind and the
`ask-review-file` rule, on the first question only; the rule is also met by an open recorded pull request of the task, which the hook stores as a `link` output titled `Pull request #N` on the task's item and quotes in the ask as `(preview: PR #N)`, `docs/decisions/2026-12-11-review-preview-pr.md`) is raised and reminded like any ask: since 2026-12-08 Review asks are no longer
batched for a morning push (`docs/decisions/2026-12-08-stored-go-item-runner.md`; the batching was `docs/decisions/2026-11-29-morning-review-batch.md`).
Migration 0053 dropped the `asks.batched_at` column and the digest, kanban and `ask-opened` event readers of it went too. The hook's
`tool-used` event of `SendUserFile` carries the `paths` sent (at most 8, 512 characters each).
`headwork clean` (`ops/clean.rs`, pure decisions in `core/src/clean.rs`; it also sweeps close locks, see above) removes the worktrees of merged (session
ended) and closed tasks through the project's own `worktree_remove`, and Claude Code agent worktrees inside main
checkouts (`.claude/worktrees/agent-*`) whose locking agent is gone and whose branch is merged (branch deleted with
`git branch -d`), superseded by commits of the same subjects, or gone upstream (branch kept). A kept worktree of a closed task, listed by git or not, goes through `settle`
above instead, and `--dry-run` makes the same checks. Of the others it never touches a dirty
tree, a live task's, a running agent's or one no task owns; it lists each with the reason. It also deletes the
branches closed tasks were logged keeping (`branch-kept`) once they landed, and lists the rest. "Merged" means the main
checkout's `HEAD` or its branch's upstream contains it; `clean` fetches that upstream first, and a close fetches it
before it keeps a branch (`ssh.rs`: batch mode with the user's own `core.sshCommand`). `--gc` runs plain `git gc`
in a main checkout only when no registered job runs there and no main-only task is live.
The console runs `reap` (with `dry_run` first), as it does `clean`, `answer`, `close` and a drop; `park` and `resume` are typed commands. `headwork reap` (`ops/reap.rs`, pure decisions in `core/src/reap.rs`) ends what ended sessions left running (the
processes their launcher and `claude` started, rebuilt from parent links and start times; on unix also those `launchd`
adopted that run in the task's worktrees, which `close` ends at once) and, on Windows only, orphaned `tail` and
`bash` idle for over 10 minutes (on unix every `launchd` job looks orphaned), never `claude`, `me-studio`, `headwork`
or a registered job, nor what they started or what started them; Git Bash shells take their parents from Git Bash's `ps -el`. The `close` command (and the console's `task_close`) takes
`force` for a task stuck in `closing` whose pull requests are all merged and that has no live job (`close_forced` in
`ops/close.rs`), and for a dropped task with none: a worktree the remove command refuses is recorded `kept` instead of
blocking. A closing task whose session ended frees its worker slot, and so does a session that waits in its own
`AskUserQuestion` while running no shell, job, background subagent or part (`core/src/slots.rs`, `ops/waiting.rs`,
`sessions.waiting_since`): that is information now, because sessions are not capped: `check_start` refuses nothing for lack of a slot, and the keys that once
set a cap (`[machine] max_workers` and `idle_overflow`, a project's `max_workers`, `[leads] max_parts`) are retired
(`RETIRED_KEYS`; `headwork doctor` names them under `config-keys`). The tick raises the standing finding `many-sessions` with a notice while more than
the constant `many_sessions` (20) sessions are live; it refuses nothing (`docs/decisions/2026-11-26-gates-in-headwork.md`). A review part
(kind `review`, shape part) is recognised from the task itself (`is_review_part` in `store/src/queries.rs`); it logs how long it queued (`review-queued`), runs no builds
(0 `gate-acquired` events: a gate holder is a running command, never a session waiting on a review, so gates cannot deadlock either), and still counts as a
session holder for every other task. Machine mode, main-only kinds, dependencies and the Fable approval still apply to it (`docs/decisions/2026-11-29-review-parts-skip-queue.md`). A quiet session that can act and runs nothing frees its slot at 40 minutes in `working`, `in_review` and `merged` (`sessions.idle_since`, migration 0025,
event `session-idle`; `docs/quiet-workers.md`). Its next hook call takes the slot back, and the tick never closes it. A session whose only work is registered jobs that all hold a gate class (`cpu` or `gpu`; no ungated job, live part, background work or shell) gives up its place the same way in `working`, `in_review` or `merged`, since the gate bounds that work (`WaitFacts::runs_only_gated_jobs`, `free_gated_slot` in `ops/tick/quiet.rs`, `docs/decisions/2026-12-19-gated-jobs-free-their-place.md`); the board keeps its card In progress with the waiting badge. A standing finding with a notice is told again after the constant `retell_after_h` (6 hours; event `finding-told`), `board` and `status` list open findings, and a task the tick failed, interrupted or began closing on its own reaches the user through the notifier (`docs/decisions/2026-11-26-tick-tells-again.md`; the orchestrator's next-prompt notices went with it).
What happens to a quiet worker, its causes, times, lines and pushes, is one table: `docs/quiet-workers.md`. The `stuck` finding of a session is the record of its stall; its detail is a `StuckVerdict` (`word`, `cause`, `next_action`, `acts`, `state`, `stall`), and the board and the digest show its cause and next action. Which part wakes its lead is `core::wake` (`docs/decisions/2026-12-24-a-part-that-wakes-its-lead.md`). Asks the tick raises have no dialog: `headwork
answer` or the console's `answer` tool answers them by id (`ops/answer.rs`), recording who answered.
Standing sessions (`keep` tasks, epic #827) are exempt from the watchers that treat quiet as a stall: the stage `quiet` when the cause is nothing pending or `pr-open` (`StuckCause::left_to_stand`), the freeing of an idle place, `merged-idle`, the merged-grace and reported-done closes. They stay on for a real hang, failing checks, a conflict, a review needing action, an ended job, a merged dependency, auto-resume, park and resume, and the PR-comment delivery and hold of the Stop guard (`check_pr_comments`); a merge never finishes the item the task is linked to (`task_ended`). See `docs/decisions/2026-12-19-standing-session-watchers.md`.

Standing sessions have a place of their own (`docs/decisions/2026-12-23-standing-sessions-board-cap.md`). `board` and `status` list the live ones (`keep`, not closed or dropped) under `Standing` with name, state, open pull request and age since `queued_at`, outside the project tree, whose other tasks and parts stay; `status --json` entries carry `keep` and `age_s` with the standing ones last, and `board --json` and the MCP `board` carry a `standing` array (`name`, `project`, `state`, `pr`, `age_s`). The kanban puts an open item worked on by one in the `standing` column, outside In progress and its limit (`column_limits::in_progress_bound_of` leaves `keep` tasks out). `[standing] max` (3; 0 sets no cap) caps how many live at once across all projects: `admit` refuses one more (`AdmissionRefusal::StandingCap`, naming the holders) when the task is created. The digest keeps their asks, waiting pull requests and undelivered comments, lists of their findings only those `digest::listed_for_standing` passes, and leaves them out of `merged for you`.

A keep task's worker rules (`ops/rules.rs`) drop `## Closing yourself` and gain `## Standing session` (`STANDING_HEADING`), which every other task drops: stay open until the user releases you, one pull request per change from a new branch off fresh `origin/master`, report each, store its report and write a recap after each merge, never `done`, long work through `job_start`. The merged line for a keep task reads "headwork: PR #N merged: store its report, write a recap and wait." (`StuckCause::line`); a loop
never gets it ("Improvement loops"). When a keep task's pull request merges, the tick re-arms its planned review at the level of its latest review (`rearm_review_plan`), so the next pull request's first `report` with status `review` requests a review again; other tasks keep a plan only until it is used. See `docs/decisions/2026-12-19-standing-session-worker-rules.md`.

Only the user makes a standing session (`ops/standing.rs`, item #134, `docs/decisions/2026-12-21-user-starts-standing-session.md`): `--keep` on `headwork backlog add|start`, `keep: true` on the console's and desk's `backlog_add` (also a `backlog_edit` field) and `backlog_start`, `task_keep` for a live task, or `keep` typed in the task's tab (`FlagPrompt::Keep`). A start stores `plan.keep` (`backlog_items.keep`, migration 0081; `ops::backlog::mark_keep`), so the first spawn and every respawn from the plan set `tasks.keep` and `task-created` logs `keep: true`, followed by the event `keep-set` (`via` `start`, the actor in the event). The live paths call `Store::set_task_keep` (event `keep-set` with `via`: `console`, `desk`, `cli` or `tab`) and mark the rules of the live session unseen, so its next prompt gets `## Standing session`; the typed `keep` reply carries that section. `standing::check_may_keep` refuses every actor but the user, the console and the desk with the rule `keep-not-user` (a worker, a lead's part, a reviewer, the item runner and the tick; the worker tools have no `keep` field), and `keep` is refused with `close` `silent` (a start with a planned `close` of `silent`, `task_keep` and the typed word on a silent task). A live task is also refused when it is a part or a review task (`standing::keep_refusal`) and when `[standing] max` sessions already live (`Store::set_task_keep`). `backlog edit --keep on|off` edits the plan; the worker's `plan_add`, `plan_edit` and `analysis_brief` have no `keep`. A release clears it as before. An item's loop ("Improvement loops") is copied to the task spawned for the item, not to its own analyzer or epic explorer, and such a task gets `keep` at spawn (a release still clears it).

Only the user releases a standing session (`ops/standing.rs`, item #830): `headwork close <name>` from a plain terminal, the console's or desk's `task_close` (actor `console` or `desk`, after the user's go), `release` typed in its tab (`FlagPrompt::Release` beside `silent`, `confirm` and `merge auto`), or `Release the loop` picked in the ask of a stopped loop ("Improvement loops"). Each clears `tasks.keep` (`Store::clear_task_keep`, event `keep-cleared` with `via`: `cli`, `console`, `desk`, `tab`, or `ask` for the ask of a stopped loop) and marks the rules of the task's live session unseen, so its next prompt gets the plain worker rules. `close` and `task_close` of a keep task then run the ordinary checked close (`close::begin_checked_close`, the user's close counting as a lead's go) instead of the force-close they run on other tasks, unless the task has no session to finish it (queued, failed, interrupted, parked), which closes as any user's close does; `--force` and a forced `task_close` do not release (they act only on a task stuck in closing); an open pull request, ask, job, live part or missing report refuses with its usual reason, `keep` stays cleared, and the reply says the session now finishes with `done` and that a second `headwork close` closes it unchecked. The typed `release` and the loop's ask only clear `keep` and start no close; the typed one's hook reply carries the filled `## Closing yourself` section and no rules render in that reply, so a rules change in the same prompt reaches the session at its next prompt as plain worker rules. A worker's own close (`close_own`, `done`), the Stop hook and the tick never clear `keep`: `standing::release` refuses every actor but the user, the console and the desk, and a worker's close of its own keep task is refused "a standing session is released by the user". See `docs/decisions/2026-12-19-user-releases-standing-session.md`.
Leads (`docs/leads.md`) start with L1: a task's shape (`core/src/lead.rs`: `Lead`, `Part { parent }`, `Plain`, from
`tasks.parent_id` and `tasks.lead`, migration 0013), `[leads]` (`part_title`), a
part waiting behind its lead in the queue, a lead's `done` refused while a part is not
closed (`lead-parts-live`), and a lead's drop or close ending its parts first (`Store::drop_task`, `ops/close.rs`).
L2 places them (`ops/place.rs`): a lead gets a workspace of its own titled with its shown name whatever `[layout] mode`
says, its parts and helpers open as tabs of the lead's workspace (by recorded id, then by title; a part is refused when
it is gone), a part's tab is titled by `part_title`, its release closes only its tab, and resume brings each
lead back before its parts.
L4 adds the tick conditions `orphan-part` (a part open while its lead is over or failed) and `stray-tab` (a part's tab
outside its lead's workspace), a line in a lead's next prompt per part waiting on the user, the tree `board`, and
`status` (`ops/status.rs`, roll-up in `core/src/lead.rs`), a CLI command.
The `close-go` and `close-kept` events are recorded for every task, not only leads. A worker (or lead) in `working` or `in_review` whose newest `Close` go still stands (`Store::close_go_current`: no `close-kept` and no `pr-state` event after it) closes with its open pull request left open (`PrEnd::LeftOpen`, event `pr-left-open`); so does `done` with outcome `partial` while an item of the task is blocked with reason `event` (`close::begin_own_close_partial`). Otherwise an open pull request refuses with `Refusal::PrOpen`, which names both ways out (`docs/decisions/2026-12-20-park-and-close-leave-the-pr-open.md`).
`[leads] ask_before_close` (default on) holds a lead's own close and the tick's merged-grace close until the user
answers its ask headed `Close` with a go (`close-go` event, refusal `lead-close-unasked`); the lead's rules gain "Ask
before you close" while it is on. A task whose `close` flag is `silent` (every reviewer part spawns so; `CloseMode`, `tasks.close_mode`; kind `silent` (`SILENT_KIND`) still maps to it) never asks: it closes without the go; `auto-when-clean` (the default for every kind; `confirm` only on the user's or the brief's words) closes without it while the task is clean (`ops::close::is_clean`: a merged pull request, or none recorded still open (only merged or closed ones) and the report sent to the parent; newest review, if one ran, done or cancelled (a planned review that never started is moot once merged); no ask, job, live part, open review, `keep` or `close-kept`) and records `auto-closed` for the digest (`docs/leads.md`). The rules folder's role files are copies headwork refreshes while their hash in `.managed` still matches; a hand-edited one is an override that `doctor` names; any other file there (`added.md`, a removed rule such as `orchestrator.md`) is not injected and `doctor` warns about it, and the next sync drops `.managed` lines of removed built-ins and deletes their file while its hash still matches (`docs/decisions/2026-11-30-close-clean-without-pr.md`). The merged-grace close acts (`TickStage::MergedGrace`); for a merged task without a report it first stores the merged pull request's text as the ticket's `report` output (actor `tick`). The tick's `merged_idle` stage raises the standing finding `merged-idle:<task>` (age from the `merged` transition, the reason is core's `Refusal` for the same `CloseFacts` the merged-grace close uses) once a task has stayed `merged` for `merged_idle_min` (60) minutes. A planned review (`tasks.review_plan`, `review` at spawn, `ops/flags.rs`) is requested at the first `report` with status `review` or at the `done` of the lead or part it was planned for (refused with `review-planned`, except when nothing lies between base and head: then the plan is cleared or the requested review cancelled and `done` goes on, `docs/decisions/2026-12-11-empty-planned-review.md`), whichever comes first, whether or not the tick already moved the task to `in_review`; a part's reviewer is another part of its lead (`docs/decisions/2026-12-06-parts-planned-review.md`). The user's `silent`, `confirm`, `no review` or `review N` in the lead's tab changes the flags.
The flag table (`core::flags::defaults`, `ops::flags::table_facts`) fills every flag a plan or a spawn leaves out: review 1 (none for `explore`, `silent`, `review` and main-only kinds, none where no review can start; a plain spawn still plans none unless given), Opus for `explore` and level 3 else the configured model (within the project's allowed models), effort high at level 3 else the session's own, close `silent` for the quiet kinds else `auto-when-clean`, and the merge mode below. A plan also stores `close` and `effort` (migration 0047; `docs/decisions/2026-12-04-flag-table.md`).
The `merge` flag (`MergeMode`, `tasks.merge_mode` from migration 0043, `--merge` and the `merge` param of `spawn` and `part_spawn`) comes from the flag table unless a spawn or a plan names another (`core::flags::defaults`: `auto` at every review level and for every kind, else `ask` under the project's `merge = "human"`; reviewer and explore spawns follow the same row; `docs/decisions/2026-12-04-flag-table.md`, `docs/decisions/2026-12-09-one-merge-flow.md`); a plan's `merge` field (`plan_add`, `plan_edit`, `analysis_brief`; `backlog_items.merge`, migration 0046) beats the default where `check_merge` lets it stand (`docs/decisions/2026-12-03-plan-merge-field.md`); `auto` lets the worker merge its own pull request without the `Merge` ask once its planned review passed with no open finding, the checks are green and the pull request merges cleanly. `core::flags::check_merge` refuses `auto` only under the project's `merge = "human"`; the spawn tools and the prompt path run that one check (`ops::flags::merge_refusal`). A start from a plan keeps a respawned task's own mode only when the user chose it (`Store::merge_chosen_by_user`: a `flags-set` event with `decided_by` user), else the plan's, where `check_merge` lets it stand, and logs `flags-refused` (`MergeFacts::planned_merge`) when it drops one; a defaulted `ask` is recomputed from the table. The guard rule `merge-ask-unanswered` (`guard::merge_ask`) refuses an `ask` task's `gh pr merge`, and a run of the project's `deliver` command without `--no-merge`, while no `Merge` ask is answered. The worker rules' `## Merge when clean` section (`MERGE_WHEN_CLEAN_HEADING`) is the one merge flow and is rendered whenever the task is on `auto`, keep tasks included. The user's `merge auto` or `merge ask` in any task's tab sets the mode: a refused `merge auto` keeps the mode, says why and logs `flags-refused`; an accepted one has the hook reply carry the section, and `merge ask` says it no longer applies; `no review` and `review N` leave the mode alone. The digest tells `merged for you <task>: <urls>` from the `pr-state` events that moved a pull request to `merged` in the last day, reading the `merge` mode `record_pr` stored in the event, not the task's mode now (`docs/decisions/2026-12-01-merge-auto-flag.md`). The guard rule `merge-auto-comment` (`MergeAsk::Comments`) refuses `gh pr merge` of an `auto` task while a comment of the user's on its pull requests has no `pr_reply` or cannot be read, a `Merge` answer or not ("PR comments").
Review flows (`docs/review-flows.md`) start with R1: the pure model in `core/src/review/` (the `review [<flow>] <level>
[<focus>]` parser, flows as TOML graphs and their validation, ready-node scheduling, the review state machine, the
dispute rule), migration 0019 with `Store::request_review`, `move_review` and the node and finding queries
(`store/src/reviews.rs`), and `ops/flows.rs`: the built-in flows embedded from `flows/` (`BUILTIN_FILES`; a test keeps
it in step with the folder), overridden or added by `<home>/flows/<name>.toml`, checked by `headwork flow check`.
R2 starts reviews: `[reviews]` (`lead_model`; `flows` by task kind; `parallel`; `floor`,
`max_round_findings`, `max_task_findings`), the
`UserPromptSubmit` hook's trigger in a lead's or part's tab (`review_trigger` in `ops/hook.rs`: the user's own prompt only, a
`requested` review and a line telling the lead to call `review_start` (a planned review starts by itself at the lead's or part's
`report` with status `review` or at its `done`, `StartMode::Auto`, on the committed `HEAD` even with a dirty tree); a near miss, an unknown flow or a review already
open get a line and no review), the lead's or part's tool `review_start` (`ops/review.rs`: refused without a request
`review-unrequested` or with uncommitted changes `review-dirty`; pins HEAD and the merge base with the default branch,
makes a detached worktree at the part's `worktree_path` with `git worktree add --detach`, starts the part
`<slug>-review` of kind `review` (`REVIEW_KIND`) on `lead_model` with a brief holding every node's exact prompt from
`core/src/review/prompt.rs`), `rules/reviewer.md` for that part, the guard rule `reviewer-write` (a review part edits
only the temp folder, and makes no commit, push, tag or branch and no `gh pr` write; its builds run in the cpu gate); a review
part's worktree is removed with `git worktree remove --force`, never the project's command.
R3 is the loop (`ops/review_loop.rs`): the reviewer tools (only a task of kind `review` sees them) `review_next` (ready
nodes with their model and exact prompt, marked running, at most `parallel` at once), `review_node_done`
(findings, an `each` instance's `verdict` or `verdicts` on its `checks`, or `failed`), `review_deliver` (refused while a node is open, `review-nodes-open`;
findings a verify stage rejected stay back), `review_verdict` (fix accepted or rejected, dispute accepts, keeps or cited with a `citation`;
`settle_dispute` applies the level: accept, argue back once, keep or cited accept, never ask) and `review_finish`; the lead tool `review_resolve`
(every waiting finding fixed or disputed, committed, `review-dirty` otherwise; it pins the new HEAD and moves the review
worktree there). Disputes never ask the user (`docs/review-flows.md`, section 16); the tick settles a review an older build left in `asking`. A lead's `done` is refused while its review is open
(`review-open`). `part_drop` on a part that is `closing` or `closed` says so and changes nothing. A reviewer's `done` is refused while its review is not finished (`review-unfinished`), and the stop rule
`review-unfinished` holds a reviewer lead with ready nodes (and a free `parallel` slot) or answers to re-check, unless it
waits on its own background subagents (their hand-back messages and task notices are notices, not new turns:
`docs/decisions/2026-12-03-subagent-hand-backs-are-notices.md`). A prompt is a notice when, after any leading `<system-reminder>` blocks, it begins with `<agent-message` or `<task-notification`, with or without the `Another Claude session sent a message:` prefix; every `<agent-message from="...">` and every final task id in it ends its background work, and a prompt that starts with `<` and is no notice stores its first 120 characters as `head` on the `prompt` event (`docs/decisions/2026-12-18-settle-loudest-log-rules.md`); closing either task cancels the
review.
R4 surfaces them: `board` prints a lead's open review under it (`Store::review_summary`), `status` ends its line with
`in review (level N)` (`review requested (level N)` before it starts), `doctor` validates every flow (check `flows`: a broken one fails while reviews are on, warns while
off), and the built-in `plan` flow (target `files`) reviews plan documents; the event log carries `review-requested`,
`review-start`, `review-node`, `review-deliver`, `review-resolve`, `review-verdict`, `review-answer`, `review-finish`,
`review-cancel`, `review-fail`, `review-unsettled` (`docs/review-flows.md`, section 16), `review-queued` and `review-refused`. `review-queued` is logged on the implementing lead once the
reviewer part has left `queued` (from `set_review_target` or `start_task`), once per part, with `{review, part, queued_s}`:
the seconds between the part's creation and its first move to `spawning`, 0 when it started at once (`Store::note_review_queued`). The planned live trial at each level remains. A reviewer part is a session like
any other: its start gets the same three tries, it is reopened once, and when that fails the review ends `failed` and its lead is told
(`ops/review_watch.rs`, the tick stage `reviews`, finding `review-failed`; `docs/review-flows.md`, section 15). A reviewer that
reported it has no headwork tools (event `mcp-probe`, from `headwork mcp-missing` only; `ops/mcp_missing.rs`) is ended and counts as
lost. The same stage closes a reviewer part left open 10 minutes after its review finished and cancels a review left `requested` with nothing left to review (`ops/review_leftovers.rs`, findings `review-part-closed` and `review-never-started`; `docs/review-flows.md`, section 17). Every change of a finding's resolution is a `review-finding` event (`{review, round, finding, from, to, note, by}`, written by `Store::resolve_finding`; an unchanged write logs nothing), and `headwork review show <review> [--json]` lists the findings with that history (`docs/review-flows.md`, section 18). The digest's `Decided for you` lines name `headwork review drop` for a kept finding and skip a finding the user resolved since (`Store::digest_decided`). Ask rows keep the first question's `AskUserQuestion` header in `asks.header`.
Explorations (`docs/decisions/2026-11-27-explore-kind.md`): kind `explore` (`EXPLORE_KIND`) is for audits and read-only research. Spawn
refuses a top-level one whose brief has no `Writes:` path under `[hooks] brief_writable` (or `<home>/reports`, `<home>/epics`, `<home>/ideas`) unless it is linked to an item by
`--backlog` or the epic runner, whose ticket holds the report (`explore-no-report`,
`explore_report_check(.., linked)` in `core/src/guard/grants.rs`; the `session-context` start hook adds an item line pointing at `item_show`,
`hook::item_line`; `docs/backlog.md`, section 19); with no `brief_writable` root an unlinked one gets `Writes: <home>/reports/<project>-<slug>.md` added instead of a refusal (`explore::with_home_report`), the kind defaults to Opus (`ModelsConfig::for_kind`) and a silent close, and
the guard rule `explore-write` keeps its commits and pushes to its `Writes:` paths and refuses its `gh pr` writes. `rules/explorer.md`
(`ops/rules.rs`) tells it to end its report with `## Backlog candidates` and ask the user one multi-select `AskUserQuestion` headed
`Backlog`; `ops/explore.rs` records the answer as the event `backlog-picked` (from the `PostToolUse` hook) and lets the explorer, and
only it, use `EXPLORER_TOOLS` (`backlog_add`, `ops/mcp.rs`): headwork caps its adds at the number of picks (`adds_left`,
`Store::backlog_pick_counts`) and refuses more as `backlog-unasked`, unless the newest proposals round is accepted with a go (implement) and nothing open (`accepted_go`), and no later `Backlog` answer (`picked_since_proposals_decided`), when the adds and the one epic need no pick; adding exactly the picked or accepted candidates is the explorer's rule. Its adds may name `after` and `installed`. `backlog_add` takes `text` (at most 8000 characters), `title` and `brief` (the item's plan brief, at most 20000) in one call, on every tier and in the CLI (`--brief`, `--brief-file`); the length rule is `core::backlog::limits`, and a refusal names the field, the length, the cap and the way out (`docs/decisions/2026-12-19-item-length-caps.md`). A lead's or part's `backlog_add` is a proposal (`ops/propose.rs`): refused with an epic, a parent, another plan field or the owner `user`, it adds a plain agent item (blocked `depends` while an `after` or `installed` item is not done) with a note naming the task and its item (a part's lead's), and logs `item-proposed`, all in `propose_backlog_item`'s immediate transaction. The task is not linked to the item, so the analysis runner takes it. There is no cap; a lead that is an explorer adds as an explorer, and a part of an exploration is refused. An add logs
`backlog-added` with the task and gets a `Source:` suffix. An epic explorer (`docs/backlog.md`, section 12; `ops/epic.rs`) is the explorer
`backlog analyze` (or the console's `backlog_analyze`) of an epic spawns, or a runner's re-plan, linked to it and recorded on its task (`tasks.epic_id`, migration
0033), with a generated brief whose `Writes:` line is the plan notes file under `<home>/ideas` (`<home>/epics` for a legacy epic), never committed; it plans the
epic's children with `EPIC_TOOLS` (`plan_add` and `plan_edit` take `not_before`, `YYYY-MM-DD` as in `backlog_add`, blank on `plan_edit` clearing it, and `plan_list` shows it; no `Backlog` ask; `plan_add` is exempt from the pick cap), and its task's end blocks an analyzed epic for the user's review (a re-plan's end leaves it in progress).
Start holds (`docs/backlog.md`, section 22; `core/src/backlog/hold.rs`, `store/src/holds.rs`, `ops/holds.rs`): `Store::start_task` refuses a queued task as `Refusal::Held` while another live task of its project plans a store migration or works on the same scene (`tasks.migration`, `tasks.scene`, copied from the item's plan or set by `spawn --migration --scene`); the item and epic runners skip a held item and log `item-held` once per item and holder.
The item runner (`docs/backlog.md`, section 17; `ops/items.rs`, `ops::items::run` between every `pump`'s queue and the epic runner;
`store/src/items.rs` for the claim `claim_item`, the stale claims; migration 0052; the In progress limit (`store/src/column_limits.rs`, `core/src/wip.rs`, migrations 0059, 0066 and 0080, `headwork limit`, `docs/decisions/2026-12-10-column-wip-limits.md`; it counts active work only: tasks that wait on the user hold no place and count against the Needs you limit, analyzers are in Analyze, `wip-full` logs a full column once per stretch, `docs/decisions/2026-12-13-wip-counts-active-work.md`);
`docs/decisions/2026-12-08-stored-go-item-runner.md`) acts as headwork at any hour, claims each ready item with the go
(`backlog_items.go_at`, set only by the user), starts it with `ops::backlog::start_item`, blocks a failed start `task_lost`, reconciles claims
no task took, and logs `item-started`, `item-start-failed`, `item-runner-error` (once until `item-runner-ok`, with the standing tick condition `item-runner-error`, tick stage `items`) and `item-runner-ok`.
The epic runner (`docs/backlog.md`, section 13; `ops/epic/runner.rs`, `ops::epic::run` after every `pump`'s queue and item runner, pure step
`core::backlog::epic_step`, migration 0034 `epic_replans`; `docs/decisions/2026-11-28-epic-runner.md`) claims, spawns and links each
ready child of an epic in progress up to `max_parallel`, adds and starts an `explore` re-plan child when a child is blocked
`task_lost`, `partial` or `dep_cancelled` or none is open (a paused child is no cause and never starts), starts only `kinds` of the child's own project (any project headwork runs), reconciles claims left
without a task, and blocks the epic `decision` at `max_replans` re-plans (migration 0034 `epic_churn_blocks`; tick conditions
`epic-churn` and `epic-runner-error`). The kind's models come from `ModelsConfig::for_kind` and `for_part`. Parts of an explore lead are
kind `explore` too and report to the lead.
The delivery policy (`docs/review-flows.md`, section 13; `core/src/review/policy.rs`) lists findings below `[reviews]
floor` or over `max_round_findings`/`max_task_findings` for information instead of delivering them (no verify node for
those below the floor), drops a later round's repeats of earlier findings, runs another round only after an important
fix, and shows each review's fresh tokens on `board` and `status`. Section 14 (migration 0029): an `each` node starts on
an input's findings once that input is over, verify batches per node (level 2) or per node and file (level 3), and a
later round of a flow with an `every_round` node reviews only the fix commits (`round_base_sha..head_sha`) with the
`every_round` nodes, the nodes that had an important finding fixed and verify. Migration 0030: commits that land in the
lead's folder while a round runs are flagged at delivery (`reviews.late_commits`) and earn exactly one more fix-scoped
round (`round_due`'s `late` case).
The `agents` table (migration 0020) holds each subagent's type, description, model, depth, parent agent and first and last
response, filled by the usage reader with the usage rows; the `SendMessage` `tool-used` event carries `to` and a short
`summary`.
Store migrations have their own section below.

Migration notes (`docs/migrations.md`) tell another machine what a change asks of it: one TOML file per note in a repository's
`migrations/`, read from the remote default branch (`adapters/src/notes.rs`: fetch in batch ssh mode, `git show`, never the working
tree), parsed and checked by `core/src/migrate.rs`, recorded per machine in `migrations_applied` (migration 0023,
`store/src/migrations.rs`) and run by `headwork migrate` (`ops/migrate.rs`: sources are the projects' main checkouts). `doctor` check `migrations-pending` and the finding `migration-pending` (raised by `ops::migrate::check_pending` after a successful update and by the tick stage `migration_check` once a day, `docs/decisions/2026-12-21-migration-check-daily.md`) (which reaches the user through the notifier and the digest) surface pending notes (a note the installed build does not carry yet is `unreleased` and waits; exit 5 of `apply`, `docs/decisions/2026-12-10-notes-wait-for-release.md`)
(the `update.json` notices were removed on 2026-12-08);
`scripts/check.sh` validates `migrations/` and, on a pull request, its `Migration:` line; `release.yml` lists new notes in the
release. Every pull request body carries `Migration: migrations/<id>.toml` or `Migration: none (<reason>)`. A body line `Rollback: <reason>` lets a
change through that goes back to an older master version of a file (`scripts/rollback-check.sh`, a step of `check.sh`;
`docs/decisions/2026-12-17-rollback-guard.md`). A body line `Freeze: go by the user, <YYYY-MM-DD> (#<item>)` lets `feat` commits
add more than 20 net lines to the charter's frozen paths (`scripts/freeze-check.sh`, a step of `check.sh`; it checks the
form of the line, not the store; `docs/decisions/2026-12-29-freeze-check.md`).
The backlog (`docs/backlog.md`, migrations 0026, 0027, 0031, 0032, 0033 and 0034; it was the to-do list) lives in the store: `store/src/backlog.rs` holds the rows (`backlog_items`), `ops/backlog.rs` changes items for `headwork backlog` and
the console. The `backlog.md` file, `backlog import` and `backlog export` were removed on 2026-12-19. Each item has a stored status (`backlog`, `in_progress`, `blocked`, `done`, `cancelled`;
section 10): moves go through the pure guard `core::backlog::transition` and `Store::move_backlog_item` (logs `backlog-moved`), adds through
`transition(None, ...)`.
Paused items (`docs/backlog.md`, section 10; `docs/decisions/2026-12-05-paused-items.md`; migration 0048): the block reasons `paused` and `dep_paused`, not a status. `backlog block --reason paused` pauses; only `backlog unblock` by the user resumes (`PausedByUser` for others); the pause event keeps the earlier block (`from_blocked_reason`, `from_blocked_note`, `pause: true`) and `latest_block_event` and `newest_block_move` skip pause events; an epic's pause pauses its children (note `paused with epic #N`); `settle_dependency_block` turns direct dependants `dep_paused`; `migrate.rs` runs the `REBUILDS` with foreign keys off. Handlers skip these items; the kanban shows them in the Paused column.
The board's columns come from the user's stored go (`backlog_items.go_at`) and the analysis runner's queue, not from a mark (`docs/backlog.md`, section 10, "The go and the board's columns"; `docs/decisions/2026-12-09-analyze-column.md`; migration 0055 dropped the old per-item column of migration 0049): an open item with a go is a To Do card, one under its analyzer or in the runner's queue an Analyze card, and any other open idea is no card (`backlog list` shows it). The kanban has seven columns (`analyze`, `todo`, `in_progress`, `needs_you`, `on_hold`, `paused`, `standing`; shown by `backlog list` and `board`).
Item dependencies and epics (`docs/backlog.md`, section 11, migration 0032) live in `backlog_deps` and the `kind` and `parent_id` columns: `core::backlog::check_dependency` and `check_parent` are the pure guards, and `write_move` settles the block of every dependant (`settle_dependency_block`) after any move of an item, so the CLI, the tools, a task's end and close all keep the gate. An edge may wait for the install of its dependency (`backlog_deps.needs`, migration 0072; the tick stage `installs`, `ops/installs.rs`; `docs/backlog.md`, "Edges that wait for the install"; `docs/decisions/2026-12-20-installed-dependency.md`).
Epics merge part by part (`docs/backlog.md`, section 16; `docs/decisions/2026-12-10-drop-epic-integration-branches.md`): every epic is plain, its parts merge into the default branch in dependency order, and the per-project one-migration start hold (section 22) keeps two migrating parts apart.
The idea flow (`docs/backlog.md`, section 15; `docs/decisions/2026-11-29-idea-flow-f1.md`): `backlog analyze` (tool `backlog_analyze`) spawns an `explore` analyzer per item, linked by a move of kind `analyze`, whose end blocks the item `decision` for review by a move of kind `analysis`; `backlog later` (`backlog_later`) parks it back in the backlog (kind `later`), `backlog unblock` starts it from its stored plan, and the guard refuses a bare start of an item never analyzed (`MoveVia` tells it from a spawn).
`spawn --backlog <id>` links an item and moves it to `in_progress`, and a spawn without it gets an item of its own from the brief's goal line (`ops::backlog::own_item`, added and linked in the transaction that creates the task); `backlog cancel` drops the item's live task first; a worker's `done` with `partial` blocks its item (`record_partial_outcome`); the digest lists `decision`, `task_lost`, `partial` and `dep_cancelled` blocks, never `paused` or `dep_paused`; `apply_in` runs the task-end table on every linked in-progress
item (merged or closed: done; dropped or failed: blocked `task_lost`). The old names are listed in `docs/backlog.md`, section 9; the command alias, the `todo_*` tools and `spawn --todo` are gone, and `[todo]` is an unknown config key.
The "Needs you" digest (`docs/backlog.md`, section 8; `core/src/digest.rs` builds it, `store/src/digest.rs` reads, `ops/digest.rs` gathers) lists what waits on the user in at most ten lines: asks, backlog items due, migration notes the tick found, pull requests whose session ended, old findings, the user's open items. It leads `board`, `status`, the park recap and resume summary, and goes out once a day through the tick's `digest` stage (`[digest]`).
Tuning values are constants in code, not config keys (`docs/decisions/2026-12-03-tuning-knobs-are-constants.md`): the
fields of `WatchConfig`, `HooksConfig`, `ReviewsConfig`, `EpicsConfig`, `DigestConfig`, `DashConfig` and the like marked
`#[serde(skip)]` take the value of their `Default` and no layer sets them; the old keys are in `RETIRED_KEYS`.
Gates (`docs/decisions/2026-11-26-gates-in-headwork.md`): CPU-heavy work (cargo build, test, clippy and bench, `check.sh`,
renders, scans, `git gc`) holds one of `[gates] cpu` (3) machine-wide slots and training one of `gpu` (2). The classes, the
owner file and the pure decisions are `core/src/gate.rs`; the folders `adapters/src/gate.rs`: `<dir>/<class>/slot-N`
made with `create_dir`, an `owner` file of `key=value` lines (`pid`, `native=1`, `class`, `task`, `worktree`, `command`,
`started`, `epoch`), a slot whose holder is gone taken over under `reap.lock`, `wait-<pid>` files served first come first
served, and the old `heavy.sh` root `slot-N` counted as `cpu`. `headwork gate run <class> -- <cmd>` (`ops/gate.rs`) waits,
saying what it waits for at once and every 30 s, runs the command with `HEADWORK_GATE_HELD` extended (a class already held
runs directly, so does everything in CI or with `HEADWORK_GATE_OFF=1`), gives the slot back and exits with the command's
code; it logs `gate-wait`, `gate-acquired` and `gate-released` into an existing `state.db` only. `headwork gate status`
lists holders and waiters. `[gates] dir` (a path override) is the slot folder, default `%LOCALAPPDATA%/heavy-slots`, else `~/.heavy-slots`
(`HEADWORK_GATE_DIR` overrides it); `held_long_min` (45) and `starved_min` (30) are constants.
A job a machine loss killed (`jobs::refresh`: a `machine-loss` event after its last start) is `parked` with the cause `lost` and a `lost: ` note (`JobRow::is_lost`) or, when it may not restart, `failed`; the tick stage `lost_jobs` starts lost jobs again (`jobs::restart_lost`, event `job-lost-restart`); see `docs/operations.md` and `docs/decisions/2026-12-20-host-loss-restarts-jobs.md`. The other causes (`core::ParkCause`) are `park` (`ops/park.rs`; `resume` starts it) and `stopped` (`job_stop`; only `jobs::start_parked`, behind `job_start` with `id` and `headwork job start`, runs it). A move into `parked` carries its cause by type (`core::JobMove`), every other move clears it, and the `job-state` event data holds it. See `docs/decisions/2026-12-25-stopped-jobs-stay-stopped.md`. A mechanical recap lists the user's newest answered questions as `the user already decided, do not ask again: ...` (`Store::answered_questions`).
A job's processes (`docs/decisions/2026-12-26-jobs-held-in-a-job-object.md`): on Windows `jobs::restart` runs every job as `headwork job hold --files <log>.<id> [--gate <class>] -- <argv>` (`ops/job_hold.rs`, `adapters/src/jobhold.rs`), which puts itself into a Job Object no process can leave, so everything the job starts is in it whatever parent links Git Bash loses. A stop (`jobs::stop`: park, `job_stop`; `jobs::end_process`: close) writes `<log>.<id>.stop`; the holder ends every process in its job and leaves once the job is empty, and the stop records the job over only when the holder is gone. A holder that dies takes its job with it, and a job's end ends whatever it left in the background. A job without a holder (unix, `job_register`, one started by an older headwork) ends as the tree of its recorded pid, Git Bash's parent links included, and the stop waits for that tree. What will not go is written into the job's note (`still running after a stop: <image pid, ...>`), the job stays `stopping`, `job_stop` fails and the park says it is not safe to restart and names the job and the processes. Once they are gone, `jobs::refresh` or a resume records the job as the stop asked: `parked` as `stopped` after `job_stop`, `parked` as `lost` after a park, so it starts again. `jobs::blocker` refuses `job_start`, a resume and the lost-job restart while a job with the same label, command line and folder has a live process; a resume or the tick then leaves it `parked` with the reason as its note, so the tick says it once.
Jobs take `gate: "cpu" | "gpu"` (`jobs.heavy` holds 0, 1 or 2, `JobRow.gate`): a gated job
starts as `<HEADWORK_EXE or this program> gate run <class> -- <argv>` (on Windows inside `job hold --gate <class>`, which runs the
gate in its own process), the stored argv stays the original so a resume wraps it
again, and `job_status` / `headwork jobs` say `waiting_for` / `waiting for cpu` while a waiter file of its pid is live;
`job_register` takes a free slot for the registered pid (`Slots::claim_for`) or warns that the job runs over the gate. The
tick stage `gates` (`ops/tick.rs`) reaps stale slots and dead waiters' files (event `gate-reaped`) and keeps the standing
findings `gate-held-long` (a live `cpu` holder past `held_long_min`) and `gate-starved` (a live waiter past `starved_min`),
one per holder or waiter, cleared when it ends. `board` prints `Gates: cpu 2/3 (...) · 1 waiting · gpu 0/2` (a `gates` field in the MCP board; only when the
slot folder exists), `status` ends a task's line with `waiting for cpu` (a lead counts its parts), and the "Needs you" digest
lists gate findings at once. The guard rule `heavy-ungated` (`core/src/guard/heavy.rs`) denies a worker's ungated cargo
build, test, clippy or bench and `check.sh`, with the hint `headwork gate run cpu -- <the command>`; its mode in code is `Enforce`
(`docs/headwork-guard-rules.md`).
The daily store backup (`docs/store-backup.md`, `ops/store_backup.rs`): the tick stage `store_backup` copies `state.db` with `VACUUM INTO` to `daily-<millis>.db` in the backup folder (`[machine] backup_dir`, else `<home>/backups`) once a day, keeps seven, logs `store-backup` or `store-backup-failed` only; `doctor` check `store-backup` warns past two days; `headwork restore [<copy>]` lists the copies or puts one back.
The video flow (`docs/video-flow.md`, `core/src/video_flow.rs`): the tick stage `push_outbox` pushes each new line of me-studio's
push outbox (`[machine] push_outbox`, cursor = the event `push-outbox-sent`).
Milestone 6 is park and resume (`ops/park.rs`, `ops/resume.rs`), recaps (`ops/recap.rs`) and the jobs registry (`ops/jobs.rs`), stored by migration 0005.
Resume settles the backlog after `finish_resume` (`docs/backlog.md`, section 14; `ops/resume_backlog.rs`, pure decisions in
`core/src/backlog/resume.rs`): items whose task is gone are blocked `task_lost`, those lost since the park are respawned once
(`respawns`, event `backlog-respawned`), a parked task whose items all ended is dropped and closed instead of restored,
the queue and the epic runner run, and the summary gains `## Backlog`; the park notice and the mechanical
recap name the items in progress.
Workers open in split panes (`ops/place.rs`, pure choice in `core/src/layout.rs`, pane per session in migration
0007); see "Panes" below.
Token usage (`docs/usage.md`) is read from Claude Code's transcripts by `ops/usage.rs` (pure parsing in
`core/src/usage.rs`, rows in migration 0018): one row per API response keyed by its id, tagged with the session's task
and role when written, sessions headwork did not start as `unmanaged`. The `Stop` and `SessionEnd` hooks and the tick's
last stage read new lines; `board` and `status` show each task's tokens, a close logs `usage-total`. A built-in price table (`docs/usage.md`, section 6; `[usage.prices."<model or prefix>"]` overrides it) turns them into
an estimate at API list prices, never a bill. The tick sums rows older than `keep_days` (90) per day into
`usage_daily`, and a helper `claude` gets a `--session-id` recorded in a `helper-session` event.

### `headwork wait`

`headwork wait` (`ops/wait.rs`, pure decisions in `core/src/wait.rs`) logs `wait-started` (pid, process identity, the
target as `kind`, `number` and `url` beside the readable arguments) and `wait-ended` (pid, code) events for the task in
`HEADWORK_TASK`; `Store::live_wait_records` lists the starts with no end, each with the target it recorded
(`WaitedOn`). The `Stop` hook lists every target of the task (each open recorded pull request, the open review it leads
that is running or rechecking, its running job) and `core::wait::first_unwatched` picks the first with no live wait
matching it: that is `StopFacts.waiting_on`; `wait_running` is true for any live wait and excuses `stop-unfinished` whatever it watches, and not while a delivered comment of the user's is unanswered ("PR comments").
A wait that sees its pull request merged or closed writes that state to the task's recorded pull request
(`Store::record_pr`), so the rule stops asking. `docs/operations.md`, "Waiting in the background".

`--merge` adds no second watcher: the same loop asks `core::wait::merge_step` what each look means and
`core::wait::refusal` what a refused `gh pr merge` means, and reads the merge rules through `guard::merge_ask`. The host
calls are `GitHost::merge_pr` and `GitHost::has_workflows` (the latter lists `actions/workflows` and counts only files
under `.github/workflows/`).

## Improvement loops

A loop is a standing session with a goal. Only the user starts one, on a backlog item: `headwork backlog add|edit
--loop "<goal>" [--loop-max-cycles N] [--loop-metric "<command>"]`, or `loop`, `loop_max_cycles` and `loop_metric` on the
console's and desk's `backlog_add` and `backlog_edit`. Every other actor (a worker, lead, part, explorer or analyzer) is
refused with `keep-not-user` in `ops::backlog` (`check_keep_plan`, `check_keep_edit`), which the CLI and the tools share, so a
loop never starts another loop; the loop fields of `plan_add`, `plan_edit` and `analysis_brief`, which only explorers and
analyzers call, are therefore always refused.

Setting a loop sets the item's `keep` in the same write, and `keep off` is refused while the item has one. A new `loop` on an
edit replaces the goal, the limit and the metric together. `off` in any letter case is never a goal, in an edit or in the
answer to the `Loop goal` ask; `loop off` (refused on an add) clears the three and `keep`, unless
the same edit sets `keep` on; on an item with no loop it changes nothing. Like `keep`, an edit writes the item's plan only: a
running task keeps the copy it was spawned with until it is released or closed, and the next task spawned for the item takes
the item's loop. A respawn of a task that had `keep` keeps it (`with_old_keep`), so after `loop off` it is a plain standing
session. A release does not end the item's loop: its next spawn is a loop again. The goal and the metric are at most 2000
characters. Close `silent` refuses the spawn, and `[standing] max` counts loops.

A keep task with a loop gets the worker rules' `## Improvement loop` (`LOOP_HEADING`) beside `## Standing session`, with its
goal and metric filled in. A quiet one is told to go on (`Store::loop_turn`, `docs/quiet-workers.md`): `next-cycle` when
`start` would not be refused and its item is not blocked, or when a stop is due that no refused start recorded yet;
`cycle-open` when a cycle never ended. A pause, a parking machine, an open pull request, a limit, a recorded stop or a block
leaves it to stand, and its merged pull requests are no cause of their own, so it never gets the `pr-merged` line. An open
cycle with a mergeable open pull request and nothing running is `cycle-open` too. A finished or failed review counts
only when it was requested during the open cycle. After 3 loop lines with no cycle started or ended the user is only told. A loop's lead rules
drop `## You are the lead of this task` and `## Silent or confirm, and review`
(`docs/decisions/2026-12-26-loop-next-cycle-nudge.md`).

A task with a loop (`tasks.loop_goal`) works in cycles, one change and at most one pull request each. Its session calls the
MCP tool `loop_cycle` (listed only for such a task): `start` with `pick`, `why` and the `skipped` alternatives, `end` with
`outcome` (`merged`, `failed`, `reverted`, `abandoned`), `pr` and `metric_value`. Each cycle is a row of `loop_cycles`,
numbered per item and counting up for as long as the item lives. The cycles of the current loop are the trailing run of rows
whose task has its goal and metric. The cycle limit, the streaks, the best metric and the stops see only that run, so a loop
replaced with another goal or metric starts with its whole budget and no old stop, while the same goal and metric set again,
with a higher limit or not, counts on. The open cycle, the day's cap and the pull requests see every cycle of the item. A start and an end each log `loop-cycle` (`step`), and the cycle has one `decision` output on the ticket:
`Cycle N: <pick> because <why>, skipped <alternatives>; outcome <...>`, stored at the start and replaced at the end.

`Store::start_loop_cycle` reads the facts and writes the row in one transaction; `core::loop_cycle::check_start` decides. It
refuses (event `loop-cycle-refused`), in this order, when:

| Refusal | Passes when |
|---|---|
| the user released the task | never |
| the machine is not `normal`, or dispatch is paused | the user resumes it |
| the last cycle is still open | it is ended |
| `loop_max_cycles` cycles of the current loop are used up | never; the loop reports and waits |
| the last `[loop] max_failed` (3) cycles did not merge | the user answers |
| the loop has a metric and the last `[loop] plateau` (5) cycles gave no lower one than the best merged cycle before them; a cycle that did not merge or gave none counts | the user answers |
| a pull request of the loop is open: the task's, its parts', or an earlier task's of the item | it merges or closes |
| `[loop] max_cycles_per_day` (12) cycles started in the last 24 hours | the oldest is a day old |

0 turns a `[loop]` limit off. When nothing the store holds refuses the start, or only an open pull request does,
`ops/loop_cycle.rs` first asks the git host about the loop's pull requests; in an outage the start is refused.

A pull request or repository the host cannot resolve (it was deleted, or this login lost it) does not fail that lookup. When
recorded open ones are lost and hold the loop, the start marks their rows (`prs.lost_at`, with the block's note and the
question), blocks the item as `decision` and gives an ask headed `Loop PR` that names them all. `Count it as closed` closes the
rows (`prs.written_off_at`, event `loop-pr-closed`) and takes the block off, as the user's own unblock does; `Release the loop`
does both and releases the session. When the host resolves one again, its row is the host's once more. A `done` that fails on
a lost pull request of a loop gives the same ask, since a released loop starts no cycle that would. With only the repository
lost and nothing recorded, the cycle starts with a `warning` (event `loop-repository-lost`). What the plain lookup of every
close and the tick makes of a row the user wrote off is in `docs/decisions/2026-12-26-lost-pull-requests-written-off.md`.

A start first takes off a block of the loop's own whose cause is settled, whatever it comes to. When the task begins to close, a
block of the loop's own goes too (`task_ended`), so the item finishes with the task.

`core::loop_cycle::check_end` decides an end, which works while the loop is released or paused too. It needs an open cycle, a
finite metric and, when `pr` is given, a pull request that a task of the loop reported. `merged` also needs `pr`, the git
host calling it merged, no earlier cycle that ended as merged with it, and `metric_value` when the loop has a metric.

The two refusals that wait for an answer are a stop (`LoopStop`). The refused start records it on the last cycle
(`stop_reason`, `stop_note`) and blocks the item as `decision` with that note, unless something else blocks it; from then on
the stop stands whatever the limits say. The refusal gives the ask: header `Loop`, a question to repeat word for word that
names the item, the cycle and the reason, and the options `Go on`, `Change the goal` and `Release the loop`. The `PostToolUse`
hook acts on the answer (`loop_cycle::record_answers`) when question and options are those:

- `Go on` sets `continued_at` on that cycle, from which both streaks count anew (event `loop-continued`), and takes the stop's
  block off the item. The user's own unblock of that block does the same; a worker's `item_unblock` does not.
- `Change the goal` leaves the stop (event `loop-goal-wanted`) until an ask headed `Loop goal` is answered. The answer becomes
  `loop_goal` of the task and the item, their `loop_metric` is cleared, and the loop goes on. It is the same loop: the item's
  earlier tasks with the old goal and metric take the new ones too, so it keeps its count.
- `Release the loop` clears `keep`, even when the stop was cleared meanwhile. Every release takes the loop's own block off the
  item (`Store::clear_task_keep`), whether picked here, typed, or by a close.

The user's own words, another question or other options change nothing. The reasons are in
`docs/decisions/2026-12-26-loop-cycles.md`.

**Risky paths.** A loop's pull request (its session's or a part's) that changes a path of `[loop] ask_paths`
(`core::ask_paths`; default: store migrations, `plugin/`, the guard rules and hook, the merge hold and the file lists it reads
(`adapters/src/pr_files.rs`, `forge.rs`), stops, release, stop defaults (`core/src/loop_config.rs`) and `rules/worker.md`, `.github/`, `scripts/release*`) is
`merge: ask` for that pull request only. `headwork wait --checks <url> --merge` reads its file list from the git host, a renamed
file under both names, and refuses; a list the host cannot give, or one cut off at 3000 files, is a failed look. A loop's
`Merge` answer counts only when it starts with `Good` and its question names the pull request's URL, so neither a refusal nor
an earlier cycle's answer releases it. A loop merges no other way: the rule `merge-loop-unchecked` blocks its `gh pr merge`
and delivery-script merge, and a project with a delivery script has its loops run it with `--no-merge` and merge with the wait.
The answer is tied to the pull request, not to its head: a push after it merges under the same answer.

**Audit trail.** Each cycle is a `loop_cycles` row, one `decision` output on the ticket and `loop-cycle` events; refusals are
`loop-cycle-refused` events. A live loop's `Standing` row on the board shows the cycle number, its pick and the open pull
request, the digest has a `Loops in the last day` line for each loop with a cycle in that time, and `headwork numbers`
counts `loop_cycles`, `loop_merged`, `loop_failed`, `loop_untouched` and `loop_reverted_30d`. The stops a user has without
waiting for one: release the session, `headwork dispatch pause` and `headwork park`.

## Numbers

`headwork numbers` (`ops/numbers.rs`, counting in `store/src/numbers.rs`, weeks and shares in `core/src/numbers.rs`) prints
headwork's leverage per project and ISO week from the events and the usage rows; `--record <ITEM>` stores the last finished
week as a ticket output. `docs/numbers.md` names each figure's source event.

## Proposals

The proposals flow (epic #729, `docs/decisions/2026-12-13-proposals-tool.md`) puts several open choices to the user as one
round of numbered proposals. The pure part is `core::proposals` (`docs/decisions/2026-12-13-proposals-core.md`); the rest is
`ops::proposals`, the store's `proposals.rs` and the hook.

- **The tool.** The MCP tool `proposals` is listed for every task role (worker, lead, explorer, analyzer) and for the desk, not
  for the console. Input: `problem` (the round's introduction, at most 500 characters: what happens today, who or what it affects,
  why a decision is needed), `proposals: [{problem, statement, background, alternatives: [string]}]` (`problem`: the part this
  choice settles; `background`: only the reasons for the recommendation) and `keep_open` (default true, carry the previous
  round's open proposals with their numbers and problems kept). It is refused while the previous round's ask is still
  unanswered, when the round would hold none or more than 10 proposals, and on the core constructor's refusals (an
  empty background, a `## ` line, more than 4 alternatives); on new input only, also a missing or blank `problem` of the round
  or of a new proposal, one with a `## ` line, a round problem over 500 characters (the message says what to write;
  `docs/decisions/2026-12-30-proposals-problem-first.md`), a proposal with one or two alternatives and a round 1 in which no proposal has three or more (stored rounds still read; a leading `A:` or `A.` matching the
  alternative's own letter is stripped). It stores the round, writes `<home>/proposals/<task>-r<N>.md`
  (the Markdown with folded backgrounds; the desk, which has no task, uses `desk-<session>`) and returns
  `{round, path, header, report, ask_question, ask_options, open, next}`. The agent prints `report` in the session as it is
  (`core::proposals::render_report`: the Markdown with the backgrounds unfolded, no length limit; after the read-as line it
  shows `The problem: ...`, the open count, then per proposal `N. Problem: ...`, `**Proposal: ...**`, the alternatives and
  "Why this"; a round or proposal stored without a problem leaves that line out), sends `path` with
  `SendUserFile`, pushes, then asks `ask_question`, unchanged, as one question headed `Proposals` whose options are `ask_options`
  (`core::proposals::ask_options()`: `Accept all and implement (Recommended)`, `Park`, `Drop`). The report, the file and the
  plan's `## Answers` put each proposal's alternatives on their own lines under the statement, each indented with one tab
  (`\tA: alt`; the taken one marked). Each alternative carries its trade-off in its text (`B: refuse thin drafts — 250 lines, enforced`);
  no field (`docs/decisions/2026-12-20-proposals-variants.md`).
- **One question.** `core::proposals::render_question` is short whatever the round: `Proposals round N. The problem: ...` with
  the round's problem in full, the read-as line (when there is a previous reading, cut to 250 UTF-16 units), then the round's
  number, the open count, the reply hint and the file's name. The
  report is not checked: text printed in the same message as the ask is not in the transcript when the hook runs
  (`docs/decisions/2026-12-29-proposals-one-report.md`). Rounds stored before it may hold answers that each decided only the
  proposals one question showed; `read_pieces` still reads them.
- **Events.** No store migration. `proposals-round` `{task, item?, round, problem?, proposals, question}` and `proposals-decided` `{task, item?,
  round, reply, decisions, go, pick, unread}` (`item` is set when the task is linked to one). A reading is stored with its
  reply and read back by reading the reply against the stored round again, so `core::proposals::read_reply` is the only
  reader. A task's rounds are the events after the newest move of kind `analyze` that linked it (as `Store::grill_replies`),
  else all of its own; a session without a task owns the events it logged. `Store::proposals_rounds` returns them, each round
  with its answers.
- **The ask.** A `Proposals` header (trimmed, without regard to case, `core::proposals::PROPOSALS_HEADER`) is an ordinary
  `Question` ask: blocked state, freed slot, `ask-push`, `digest` and `inbox` show its first line (`Proposals round N. The
  problem: ...`; a round stored without a problem: `Round N: M open. ...` or the read-as line). Its `PreToolUse` is refused by the rule `proposals-unstored` (enforced) when no stored round waits for the
  answer, that is, when the newest round is already settled or there is none, or when the ask does not hold exactly one
  `Proposals` question, the round's (spacing ignored; the refusal quotes it), and by `proposals-options` (enforced) when its
  options are not exactly the three `ask_options` labels (the recommended mark, numbering and case ignored); the refusal names them.
- **The reading.** The `PostToolUse` hook (`ops::proposals::record`, beside `record_grill`) maps the answer (the label of
  `Accept all and implement`, else the typed text, where `Park` and `Drop` read as the picks; the older `Accept all` and
  `Implement` labels still map: `Reply::from_answer`) to a reply, reads it against the whole newest unsettled round
  (only when the answered question is that round's), logs `proposals-decided` and rebuilds the item's `decision` output `Proposals` (`Replaces::SameTitle`: the newest
  round's Markdown and `## Decisions so far`; `item_output_add` refuses that title). Only the hook records readings, never the
  agent. A reply that cannot be read decides nothing; the raw words reach the agent in the ask's result, and the next round
  carries every proposal and opens with "Not read: your words go to the agent".
- **Who uses it.** Since #736 the rules say so: analyzers, epic and re-plan explorers (before `plan_add`), a report explorer's
  `## Open questions`, a lead's scope confirmation, workers with two or more open choices, and the desk. The console and single
  choices keep `AskUserQuestion` (`docs/decisions/2026-12-13-proposals-flow.md`).
- **Waiting analysis.** `analysis_finish` `after`/`installed` reach the store as `AnalysisFinish::waits_for` and `AnalysisGo`
  (`docs/backlog.md`, section 15, "The grill"), so the edges and the recorded go land with the analysis block.
- **The analysis.** See `docs/backlog.md`, section 15, "The grill": a Park or Drop reading is the user's pick, `analysis_finish`
  refuses while proposals are open, the decisions head `## Answers` and the plan output's `meta.decisions`, and a plain item's
  spawned brief gets a `## Decisions` section.

## The plugin's skills and settings layer

`<home>/plugin/` (`ops/plugin_files.rs`) holds the hooks, the MCP config, the manifest, `skills/` (a fixed embedded list,
`headwork:todo` today; files the binary no longer ships are removed at each write) and `settings.json` (`permissions.allow` for
`headwork clean*`/`reap*`). Every managed `claude` start passes `--settings` with it; the desk and the console pass one merged file
(layer plus model pin, `merge_settings`). All of it updates with the binary and rolls back with `update --to`; a running session keeps
the old copy until park and resume (`docs/decisions/2026-12-19-plugin-settings-layer.md`). `doctor` check `claude-config-overlap`
(`core/src/claude_overlap.rs`) warns while the user's `~/.claude` still holds a copy. The guard rules and why each is enforced or in
shadow are in `docs/headwork-guard-rules.md`.

## Nested sessions

Hooks name their session by `HEADWORK_SESSION`, which a child `claude` (a worker's `claude -p` probe) inherits, so Claude's own
`session_id` on the hook's stdin tells them apart (`ops/hook.rs`, `run_hook`). A hook whose `session_id` is neither the
session's id nor `sessions.conversation_id` (migration 0064) is nested. `PreToolUse` guards still apply to it and `PostToolUse`
still records pushes and pull requests as the task's; `SessionStart`, `UserPromptSubmit`, `Stop` and `SessionEnd` only log one
`nested-session` event (`hook`, `cwd`, `child`, `reason`): no rules, no stop checks, no session flags, no `ProcessLost`;
`session-rules` and `session-context` return nothing and log nothing (they accept the new id of a pending switch without
adopting it). The
conversation is adopted on a `SessionStart` with source `clear` or `resume` right after a `session-end` with the reason `clear`
or `resume` (the exit ladder's `/clear`). A hook of the session's own conversation (not `SessionEnd`, `session-rules` or `session-context`) that arrives while the
task is `interrupted` fires the core trigger `SessionAlive`: `interrupted` back to the state before it, the session `live`.
The tick's pull request pass also walks `interrupted` tasks (it records, it moves nothing), and a close of an `interrupted` or
`parked` task records its pull requests before the worktree goes (`docs/decisions/2026-12-11-nested-claude-hooks.md`).

## The test guard

A process runs under test when an ancestor in the process table is `cargo test`, `cargo nextest` or `cargo-nextest`, with
start times in order along the chain so a reused pid does not count (`headwork_core::test_guard`). `HEADWORK_TEST_TMP`
is not the sign: `.cargo/config.toml` sets it for `cargo run` too. The table is read only by a destructive call and by a
detached start. Under test, `proc::kill_tree`, `kill_one` and `end_recorded_tree` (park, close, the exit ladder, restart,
reap, jobs) refuse an ancestor of the asking process and any process that descends neither from the runner nor from a
program a test started detached (`proc::spawn_detached` records it in `target/tmp/test-spawned.log`); the Zellij CLI
refuses `kill-session`, `delete-session`, the kill-all and delete-all verbs, `attach`, `quit`, `run` and every `action`
but the reading ones (`list-*`, `dump-*`, `query-*`; typing with `write-chars` or `send-keys` counts) on a session not
named `hw-test-*`. A process that descends from a recorded
detached start runs under test too, though its link to the runner is gone. The scan runs only while `HEADWORK_TEST_TMP`
is set (cargo and nextest set it for tests; an installed headwork never scans). A refusal is an error and one line in
`target/tmp/refused-kills.log` (test binary, thread, program, target with its image and, for a tree, its root, reason,
caller; stderr when the file cannot be written). The logs are kept between runs: `scripts/check.sh` trims each to its last 2000 lines, appends a header
`# run <UTC> pid=<pid> <args>` to both, and after the tests fails only when a refusal follows its own header; the
spawn-record parser skips lines that are not records. A process whose chain stops at a parent that no longer runs counts as
under test when that pid is in the spawn record with a start time no later than its own (orphan rule, in `under_test` and
for the target of `judge_kill`). The refusal's caller is the real one: `#[track_caller]` runs through `Runner::run`,
`attach`, `run_as` and the host operations that close. Every closing command sent to a host (not only under test) is also
one line in the machine-wide `host-closes.log` (`host_close_log.rs`, `docs/decisions/2026-12-19-host-close-log.md`,
`docs/zellij.md`). Decisions: `docs/decisions/2026-12-17-tests-never-end-real-processes.md`.

`kill_tree` and `end_recorded_tree` read the process table once, plan the tree from it (`headwork_core::kill_plan`) and
let the guard judge every process of it against that same table, root first; one refusal ends nothing and logs the
root, the process, its image and the caller. A parent link counts only when the child started no earlier than its
parent (`process::started_in_order`, the rule `reap` and the guard's ancestry share), since Windows keeps a dead
parent's pid and a program that reuses it must not adopt the old orphans (#909). Windows ends the plan deepest first,
each process only while its pid still has the planned start time; unix does the same and also ends the root's process
group. In production and under test no kill ends a Zellij server (a `zellij` image with `--server` on its command line,
or whose command line could not be read): inside a tree it is left with its panes, as the root `kill_tree`, `kill_one`
and `end_recorded_tree` fail with `ProcError::ZellijServer`, and each one left is a `spare` line in `host-closes.log`
(`docs/decisions/2026-12-20-stale-parent-kill-tree.md`).

## The tick loop

`headwork tick --loop` (`ops/tick_loop.rs`) runs `tick_command` repeatedly. The pure decisions are in `core/src/tick_loop.rs`:
`Timetable::poll` turns a wall-clock second into `Sleep` (at most `SLICE_S`, 10), `Run` or `Wake { gap_s }`, `restart_reason` names a
changed build or a newer schema, and `RESTART_EXIT` (75) is the exit code of a loop that hands over. `ops/build_watch.rs` holds the
installed-program stamp check. Test knobs `--runs N` and `--every-s S` let `tests/tick_loop.rs` run the loop
over a sandbox home. Events: `tick-loop-run`, `tick-woke`, `tick-loop-restart`. `[tick] every_s` is the interval
(`docs/reference.md`).

Two cadences (`core/src/tick_cadence.rs`, `docs/decisions/2026-12-10-tick-cadence-groups.md`): `Pass::Full` runs all 45 stages every
`every_s` and is the only pass that sweeps `tick-error`/`tick-hung` and stamps `last_tick_at`; `Pass::Fast` runs the 11 stages in
`fast_stages()` every `[tick] fast_s` (60) or on a nudge. `ops/tick.rs` `tick_pass` takes the pass and a `TickCache` (the host
answer, re-asked in a fast pass while it is down, and `queue_paused` of the last full pass) that the loop keeps between passes; `waiting::CachedSlots` reads the process table
once per pass. `ops/tick_wake.rs` is the nudge file `<home>/tick.wake`. `adapters/src/spawns.rs` counts child processes started
through `timed` and the process tools; the loop prints `<hh:mm:ss> tick-pass: full|fast <n> spawns <ms> ms; slowest <stage> <spawns>/<ms> ms, ...` per pass (the three slowest stages, from `TickReport::stages`), and a full pass line always ends with `; github pull_requests <spawns>/<ms> ms, pr_comments <spawns>/<ms> ms` (`-` for a stage the pass skipped), and the `tick` header line of the pass carries the time the pass began. The `pull_requests` stage first tells the host which pull requests it will look up (`GitHost::prefetch_prs`, `ops::prs::urls_to_look_up`), and `Gh::snapshotting()` reads exactly those in one aliased query per repository instead of listing the repository (`docs/decisions/2026-12-19-targeted-pull-request-snapshot.md`).

**One task's error stays with that task.** `tick_pass` records a stage that fails as `tick-error:stage:<name>` and goes on with
the next stage. A terminal host that cannot be run at all is the one exception to the keys below: whatever stage, task or session
met it, the pass records it once, as `tick-error:host`, and `close::reap` does the same. The queue pump then
leaves a task that would start `queued` instead of failing it. A stage that loops over tasks runs each through `Run::each_task` (`starts`,
`lost_sessions`, `auto_resumes`, `merged_grace`, `merged_idle`, `reported_done`, `closing`, `parts`, `pull_requests`, the typed lines and relaunches of `pr_comments`, `trust_prompts`, and
`titles` through `title::reassert`): a task whose step fails is recorded as `tick-error:<stage>:<task id>`, with the stage named in
kebab case, its open findings of the rules that stage itself sweeps are kept from that pass's sweep, and the next task is handled.
The key is swept by the first full pass in which the step no longer fails. A store that cannot record
the error still ends the stage. `lost_sessions` appends `machine-loss` for the tasks it marked whatever happened to the others, and
`close::reap` treats each closing task the same way (`tick-error:reap:<task id>`); it also runs from the CLI and MCP, so the next
full pass resolves that key whether or not the step still fails.

The same holds for the other loops of a pass, each recorded where the list says:

- `tick-error:<stage>:<task id>`: `dead-dependencies`, `quiet`, `needs-you`, `asks` (the reminders), `waiting`, `reviews` (the failed reviews),
  `queue` (`pump_queue` returns such a task as `Outcome::Errored`, so the queue, the slot rules and the runners behind it go on),
  and `live-dirs` (a task whose folder cannot be worked out is left out of the `disks` walk).
- `tick-error:lost-jobs:<job id>`, `tick-error:sidebar:<session>`, `tick-error:feature-checks:<item>`,
  `tick-error:installs:<item>`, `tick-error:desk-restart:<session>`.
- A module's own list: `pr_comments` (each pull request's settling and storing of comments, which also holds the listing
  watermark back), `review_watch`, `review_leftovers`, the epic runner's `epic-runner-error` of the child (claim settling, skip,
  start), `pr-lookup-error` of a dependency. A merged pull request that names several items finishes all it can and is read again.
- A hook journal line whose session row cannot be read becomes an event with no task.

Deliberately left to end the stage:

- A list query that cannot parse one row (tasks, reviews, sessions, asks, backlog items, the digest) fails as a whole.
- A loop whose only fallible step is a write or lookup of the tick's own bookkeeping (`rules`, `orphan_panes`, `hidden_sessions`,
  `epics`, `stranded` and held items, `gates`, `disks` levels, `migration_check`, the refine pass): a failure there is the
  store's.
- `push_outbox` is an ordered cursor: it stops at the first line that fails and retries it, so none is skipped.
- `start_task` reads every running task, so a running task that cannot be read makes each queued start fail, each recorded.

**Unknown panes.** A Zellij session whose pane listing fails for any reason is left out of `panes()` and `surface_states()`, asked
once in a pass, and its panes are unknown (`HostError::is_unknown`): a refused access is `Unreachable` (`hidden-session`), every
other failure `Unreadable` (`TerminalHost::unread_sessions`, the finding `tick-error:session:<name>`, raised by the stage
`hidden_sessions`). An unknown pane is never gone, so no task is marked lost for it, and never another program's. A resume that closes
restored panes counts it as still showing Claude, and logs `restored-panes-unchecked` with the unread `sessions` (or with the
`error` when no surface state could be read at all). A close whose
own pane is unknown finishes once the task's processes are gone and logs `pane-left-unknown`; while one runs the task stays
`closing`. `orphan-pane` findings are not swept while a session is unread.

## Desks and consoles after an install

`ops/desk_reload.rs`, tick stage `desk_reload` (slow, skipped on a sandbox or eval home). A desk or console records
a `build` event in `console::start_claude`, like a task launcher. For each live desk and console (`console::live_sessions`) whose newest
`build` event does not classify as `Current` (`reload::classify`; no event counts as old), the stage restarts it when it is quiet:
`Store::turn_open` is false (the `Stop` hook records a `turn-stopped` event when it lets a turn end; a refused stop does not),
`session_clock` shows no hook for 300 s (3600 s when the turn has no stop: an Esc-interrupted turn fires none; a session with no hook yet counts from its start), and `ask_open` is false. The restart is
`UpdateStarter::start(control::detached_args(role, id, Verb::Restart { fresh: false }))`, so `control::restart` runs in its own process;
the whole control session is never restarted here. It appends `desk-restart` (`session`, `title`, `role`, `from`, `to` = the installed
stamp, `at_ms`, `pid` or `error`). A session whose newest `desk-restart` names the installed stamp is not restarted again; once 180 s
passed and it still runs an older build (or the start failed) the stage raises `tick-error:desk-restart:<session>`, which clears when
the session is restarted by hand. No config key.

## MCP and CLI parity

**A new CLI command or option comes with its MCP side in the same change, or with an exception and its reason.** The test
`cli_parity` (`crates/headwork/src/cli_parity.rs`) walks the real clap tree and names any command or option with neither:
add the input to the desk's tool (`ops::mcp_console`; `ops::mcp` for a command on the caller's own task), or an entry in
`EXCEPTIONS`. `KNOWN_GAPS` holds what was found missing and is not closed yet; nothing new goes there. An entry a tool input
now covers, or that matches nothing, fails the test. It compares a value set only where clap lists one.

Not every MCP tool is a subcommand, and the names differ where a flag cannot carry the argument's shape. The rule: a tool and
its subcommand take the same facts and parse them in one place (`ops::flags` for spawn flags, `ops::board_json` for the board);
the table lists where the spelling differs.

| Fact | MCP argument | CLI |
|---|---|---|
| Go | none: only the user sets it | `backlog edit --go on\|off`, user only |
| Sub-bullets | `notes: [..]` | `--note N`, repeated |
| Usage grouping | `usage` `by`, same values as the CLI, `delegation` included | `usage --by` |
| Board | `board` | `board --json`: the same object (`ops::board_json::board_value`): tasks with their effort, projects, asks, `gates` |

A worker's `board` is scoped to its lead and parts; the CLI shows the whole machine.

The spawn's user-only check (`core::user_go::check_go`, called from `ops::spawn`) refuses a brief that names a
configured user-only command unless the kind is main-only. A task of kind `explore` is exempt: an
explorer edits nothing, and the `user_only` guard refuses the command itself for every task, so it may quote the name
(`docs/decisions/2026-12-14-replan-loop.md`). The names are matched as the guard matches a command
(`guard::Reserved`), so a free form (`user_only_except`, `--help`, `--dry-run`) names nothing.

The built-in `Allow` commands (`Config::all_allowable`) are `headwork release`, `headwork eval baseline` and
`headwork eval run --tier live`. None needs config: each is refused with no `user_only` entry, and an `Allow` ask may name it.
A brief that names any of them asks for no main-only kind, and a lead's part needs no lead allowance for it (`check_go`):
a release runs on GitHub, the evals over eval homes of the task's own checkout. The two eval commands are matched by
subcommand and `--tier` (`--tier live` or `--tier=live`), wherever the flags stand; with `-h` or `--help` they are not paid
runs (`core::eval::paid_command`). `plan_add`, `plan_edit` and
`analysis_brief` run the same check on the planned brief, with the planned kind (default `code`) and the item's project,
so the planner sees the refusal while it can still forbid the name (`never run \`x\``) or drop it.

## Console tools

A console session (role `console`, `headwork console`) or a desk session (role `desk`, `headwork desk`, whose writes are logged as actor `desk`) lists only the console tier of the MCP server, and every other
session is refused it (`ops/mcp_console.rs`). Read: `board`, `inbox`, `status`, `item_show`, `item_output_show`,
`item_output_list`, `backlog_list` (`unread`), `migrate_list` (`fetch` defaults to true; `note` shows one), `job_status`, `log` (`shadow` with `since` is `shadow-report`), `usage` (reads the changed transcripts first; `no_read`, `backfill`, `gaps`, `stalls`), `digest`, `comment_list`, `review_show` (without `review`: `review yield`, with `since`), `config_show` (`origin`, `defaults`, `projects`), `doctor`, `numbers` (`record` stores a note). `board` takes `items` and `gates`, and carries `dispatch` and `dispatch_waiting`; `status` with `sessions` is `control list`. `limit` shows, sets and clears the column limits. Outputs: `item_output_add` with `id` required. Backlog: `backlog_add` (`start` `go`, `analyze` or `idea`, else `[dispatch] planned_start`, default `go`; `brief` is the item's `plan.brief`, at most 20000 characters: with `go` the item is added with its plan, a `DeskPlan` move and the go in one transaction, a `Desk plan` `plan` output stores the brief, the pump runs and the reply says `#<id> started <task>`, `#<id> waits: <why>` or `#<id> failed: <error>`; an epic, a `For you` item, a main-only or unlisted kind or a turn the user did not type leaves an idea keeping the brief as `plan.brief`, with the reason in the reply; a user-only command in the brief refuses the add; `analyze` adds the idea then runs the analysis; the go is handled in `mcp_console::console_add` and on no `WritePath` because only it knows the session whose typed turn the guard checks, so the dashboard Add, the CLI and the worker tier have no `start`),
`backlog_edit`, `backlog_depend`, `backlog_undepend`, `backlog_start` (`now` starts an item never analyzed at once; `keep` starts it as a standing session), `backlog_analyze`, `backlog_later`, `backlog_block`, `backlog_unblock`, `backlog_reopen`, `backlog_retry`,
`backlog_cancel`, `backlog_order`, `backlog_read`, `backlog_relate`, `backlog_done` (`backlog_depend` takes `installed`, `backlog_block` also `paused`). Jobs: `job_forget`. Tasks (`task` is a row id or a name): `task_close` (`force` under the close rules), `task_keep`, `task_drop`,
`task_cancel`, `queue`, `answer` (asks the tick raised only; a second answer to one ask is refused saying it was answered), `clean` and `reap` (`dry_run` required). Sessions: `desk_open` and `console_open` (optional `project`, `model`, `effort`) each start a new, independent desk or console in the host through `ops::console::open`, never focusing a running one, return its title and log `session-open` as the caller; they refuse when the host is down or the project is unknown (naming the known ones). `desk_restart`, `console_restart` (`name`, `fresh`), `desk_close`, `console_close` (`name`) and `control_restart` start `ops::control` detached and the MCP tools log `session-control` (the CLI paths log only `detached`); an unknown `name` is refused with the live titles (`docs/decisions/2026-12-18-restart-control-sessions.md`). `update` (no arguments; desk and console only, a worker is refused) starts a detached `headwork update` through `ops::update::trigger` and logs `update-triggered` with `by` `desk` or `console`; the rules let the session call it only when the user asks in their own words (`docs/decisions/2026-12-21-update-reminder.md`). `release` (`update`, default true) starts a detached `headwork release` through `ops::release::start`, logged `release-asked`; here it needs a newest prompt the user typed (`Store::newest_prompt_typed`), and a worker of the `[update]` project has it too, on an `Allow` answer (`Store::release_allowed`; `docs/autoupdate.md`, "Releasing: `headwork release`"). The tick's `update` stage is the reminder: `ops::update::remind` raises or clears `update-available` and installs nothing.

The console's CLI is fail closed: only read-only headwork subcommands pass `console-admin` (`board`, `status`, `log`, `doctor`,
`recap <name>`, `migrate list`, `restore` without a copy, ...), and its PowerShell lines, and Read get the same rules as Bash. Every reader of the board shows a console only while its launcher runs
(`ops::console::live_only`).

Each write runs the op of `ops/actions.rs` (`actions::run`, with its body parsed by `ops/actions_parse.rs`) with the actor
`console`. `mcp_console::parity` maps every `WritePath`, `ItemVerb` and
`ActionPath` to a console tool and to a CLI command, or to a named exclusion (the park and resume actions, which stay the
user's, and the opening of a console or desk), with no catch-all, so a new action does not build until it is placed; a CLI
test runs `--help` on every command and flag the map names (`docs/decisions/2026-12-12-actions-out-of-dashboard.md`; the dashboard that once shared it is gone).
No spawn, park, resume, part, report, done, recap or job start, register and stop tools.

The console's guard rows (`crates/core/src/guard/console.rs`): Edit and Write only in the scratchpad and
`<home>/config.toml` (`console-edit`; the hook copies `config.toml` to `config.toml.console-backup` before each allowed
edit); no git write, `gh pr create|merge`, `headwork wait --merge` or delivery skill (`console-git`); no build tool, heavy command or `headwork gate
run` (`console-build`); no project deliver or worktree script (`console-delivery`); no admin CLI, nor the CLI forms of its
tools (`console-admin`, the refusal naming the tool). A worker's `SendMessage` to `console` or `headwork` is refused with
`UNSENT_REASON` and logged as `message-unsent`.

## Tickets

`item_tasks` (migration 0040) links a backlog item to every task that worked on it, with a role (`analyzer`, `worker`,
`reviewer`, `respawn` or `replan`) and the link time; `backlog_items.task_id` stays the live link. The migration backfilled
the rows from the move and respawn events, and the reviewer role is derived from `reviews.part_id`, never stored. The read
model is `Store::item_view` (`crates/store/src/ticket.rs`), shown by `headwork backlog show <id> [--json]` (`ops/ticket.rs`),
and the MCP tool `item_show`. `docs/backlog.md`, section 19.

Outputs on a ticket (`item_outputs` and `output_exports`, both in migration 0040; `crates/store/src/outputs.rs`,
`ops/outputs.rs`, `core::backlog::OutputKind`): immutable rows, a new version supersedes the current one of the same item,
kind and path (or title); a `decision` never supersedes unless its request says `Replaces::SameTitle`, as the analyzer's
grill answers do (`ops::analysis::ANSWERS_OUTPUT_TITLE`, rebuilt by the `AskUserQuestion` hook). The guard rule
`claude-plugin-dir` (`core/src/guard/claude_plugin.rs`, enforced) refuses a `claude` session started from a managed session without `--plugin-dir` (the fix names `--plugin-dir "$HEADWORK_PLUGIN_DIR"`); `claude --version`, `claude mcp ...` and the other subcommands pass. `worker-hook-cli` (`core/src/guard/hook_cli.rs`) refuses a parsed `headwork hook ...` in a worker's or explorer's shell; its mode in code is `Enforce` since backlog #458, though the guards stop mistakes, not an adversary running as the same OS user (one could write `state.db` directly). `analysis_finish` stores the plan as a `plan` output with the fixed fields in its `meta` (the file under `<home>/ideas` when no `brief_writable` root is set, never exported), an exploration's `done` stores its
`Writes:` file as a `report` output and exports it back, and `item_output_add`, `item_output_show`, `item_output_list` and
`headwork backlog output add|list` reach them. The MCP `item_show` is compact (`ops::item_digest`): history only on `include`, the rest counted under `omitted`; it trims outputs (`ops::outputs::OutputsDigest`): current ones carry facts and `body_chars` (a 400-character `excerpt` on `include`), replaced ones (on `include`) facts and `body_chars`, children's ones id, kind, title and item id; `item_output_add` answers with the stored output's facts, `body_chars` and the `replaced` id. The CLI keeps the full bodies. A `preview` or `render` records the size, SHA-256 and media type of its file
in `meta` when it is added and is marked `missing` by the readers when the file is gone (`ops::outputs::file_facts`,
`mark_missing`); a `Merge` ask attaches the file it sent as a `preview` of the task's item
(`ops::outputs::attach_review_preview`, called from the `AskUserQuestion` hook), deduplicated by hash. A body is exported only under `[hooks] brief_writable`, and a hand-edited file,
or one whose last text came from another item or kind, is copied to `<home>/output-backups` first. Which file holds an
exploration's own report is one rule (`ops::outputs::granted_file`): never the plan of the item's epic, which `done`
stores on the epic when edited. `docs/backlog.md`, section 19, "Outputs stored on a ticket";
`docs/decisions/2026-12-01-item-outputs.md`, `docs/decisions/2026-12-01-preview-outputs-by-path.md`.

Decisions and review outcomes (migration 0042): answering an ask stores a `decision` output on its task's item
(`outputs::record_decision`), a review's end stores `reviews.summary`, `reviews.outcome` and a `review_summary` output
(`reviews::record_review_end`); `docs/backlog.md`, section 19, "Decisions, review outcomes and recaps on a ticket".

## Pull request facts

The `prs` row of a task holds, besides the state, what the git host said when the tick last asked (migration 0041): `title`, `branch`, `head_sha`, `checks_state` (`pending`, `passing`, `failing`, `none`), `checks_url`, `review_state` (`approved`, `changes_requested`, `review_required`, `none`), `mergeable` (`mergeable`, `conflicting`, `unknown`) and `merged_at`. They come from the same `gh pr view --json` call that reads the state (`statusCheckRollup`, `reviewDecision`, `mergeable`, `mergedAt` added), so a lookup costs no extra request; `PrInfo.facts` carries them, `FakeGit` returns whatever a test sets, and `Store::record_pr_facts` writes them after `record_pr`. A merged pull request is not asked again, so its last facts stay. The checks fold as failing before pending before passing; an empty rollup is `none`. They show in `headwork backlog show <id>` and `item_show` (the pull request lines and the JSON `prs`), in the `PR` part of a `headwork board` line (`checks failing`, `conflicts`) and in `backlog list` (`pr_badges`).

## The snapshot

`headwork snapshot [--out P | --stdout] [--all] [--json]` writes one Markdown file with the board and the backlog, to
paste or share. It is read only: no store write, no event, no tick stage, no commit, and it writes into a repository only
when the user names that path. The snapshot is the view of the board and the backlog. The console runs it as its `snapshot` tool (`all` only, always the default path; docs/decisions/2026-12-14-console-snapshot.md).

- Without `--out` the file is `<home>/snapshots/<YYYY-MM-DD-HHMMSS>.md`, the folder created. `--out` takes a file or a
  folder (a folder gets the stamped name). `--stdout` prints it. `--json` prints `{ path, bytes }`. `--all` adds closed
  tasks to the board. It runs over sandbox homes too.
- `ops::snapshot::collect` reads the typed facts (`Store::board`, `backlog_items`, `backlog_history` page by page, the
  digest's queries, `item_pr_urls`, the gates line) inside one deferred transaction (`Store::read_consistent`), and
  `core::snapshot::render` turns them into text. The renderer is pure: today's date is a field of its input.
- The file is Markdown with tables, emoji and Mermaid charts, for the VS Code preview and GitHub
  (`docs/decisions/2027-01-01-snapshot-at-a-glance.md`). In order:
  - the title with date and time, one summary line (need you, running, next dated item, parked, closed since yesterday),
    the version, machine mode and gates, and a line when dispatch is paused;
  - **Needs you**: asks with options, waiting pull requests, unanswered review asks, undelivered comments, migration
    notes, items blocked on the user (`task_lost`, `partial`, `dep_cancelled`), findings to act on, and the user's open
    unblocked items. Nothing is cut. Kept worktrees and unread reports are counted below. `core::snapshot::findings`
    sorts the finding kinds; a kind it does not know is a row;
  - **Running now**: every task on the board, parts under their lead, with a State column when any is not `working` and a
    pull request column when any has one;
  - **Next**: dated items by date, then those that can start with no date;
  - **Epics**: a bar of done children and the open dependencies, and a `flowchart LR` per epic, not parked, with three or
    more links between open items;
  - **Parked**: items blocked by a decision, an event or a pause; a parked epic's row names its children;
  - **Closed since yesterday**: with pull request links, then one line counting the rest of the 14 days by project.
- Every open item is listed in at least one section.
- It holds no token, no full brief and no recap. Agent-written text is cut at a word to 300 characters, on one line, with
  `<` escaped; table cells escape `|`, chart labels escape quotes and `#`.
- VS Code shows the raw source on a click; `"workbench.editorAssociations": { "**/.headwork/snapshots/*.md":
  "vscode.markdown.preview.editor" }` opens snapshots as a preview (Ctrl+Shift+V switches by hand).

## The dispatch pause

`headwork dispatch [status] [--json] | pause [--note N] | resume` (user only; the guard rule `worker-admin` refuses it
in a worker session) stores a switch on the `machine` row: `dispatch_paused_at`, `dispatch_paused_by`,
`dispatch_pause_note` (migration 0057, `docs/decisions/2026-12-10-dispatch-pause.md`). `Store::dispatch()` is
`Dispatch::Running` or `Paused { since, by, note }`; pausing a paused switch keeps `since` and updates the note;
resuming a running one does nothing. Events: `dispatch-paused`, `dispatch-resumed`, `dispatch-override`.

What it stops: the start guard (`check_start`, `Refusal::DispatchPaused`, after the machine mode and before holds,
dependencies and caps) and the admission guard (`AdmissionRefusal::DispatchPaused`) refuse top-level work; the item,
epic and analysis runners and the tick's `auto_resumes` stop on `ops::dispatch::may_dispatch`
(machine normal and dispatch running); `resume` restores Parked tasks and their jobs and skips Interrupted tasks and the
backlog settle; an analyzer's Go records the go and spawns nothing. What goes on: live tasks, parts of live tasks
(`DispatchGate::PausedButPart`), reviewers, jobs and `lost_sessions`. The retry of a start waits.

User starts (`spawn`, `backlog start|analyze|start-deps|unblock|retry`, the console's start tools) are
refused with `dispatch is paused (since, by: note); headwork dispatch resume` unless the global `--despite-pause` flag
 sets the override of that one task. The pause stays.
`dispatch resume` clears the pause and the overrides and runs the pump once.

Shown in `board`, `status` and `digest` (with the counts of queued tasks and go-marked items waiting), and `snapshot`. The tick raises
the finding `dispatch-paused-long` after 7 days.

## Hook failures

A `PreToolUse` hook that runs out of time refuses the call: it exits 2 with "the guard did not answer, run it again", for every
tool of the matcher and every managed session, the desk and the console included. Every other failure lets the turn go on
with exit 1: an error (a config the build cannot read, a newer schema) or a panic of any hook, and a timeout of any other
event. Over an eval home every failed `PreToolUse` exits 2. A retried `AskUserQuestion` leaves one open ask: a new ask of a
session supersedes the one the timed-out call may have stored. A question the guard has already allowed goes on when only
showing or storing it is late; the journal keeps it as `slow`. The hook side records each failure itself.
It appends one JSON line to `$HEADWORK_HOME/hook-failures.jsonl` (the default home when the variable is unset), with no
SQLite: `at`, `kind` (`error`, `timeout`, `panic` or `slow`), `event`, `session`, `tool` (tool hooks, when the input parsed),
`error` (cut to 500 characters), `elapsed_ms`, `version` and `commit`. A failed journal write changes nothing else: the stderr
line and exit code are as before (`ops/hook_journal.rs`).

The hook runs its answer on a worker thread and waits until the plugin timeout minus a margin (13 s, SessionEnd 4 s;
`hook_journal::deadline_s`, checked against `plugin/hooks/hooks.json` by a test). On a miss it journals `timeout`, prints the
stderr line and exits (`Unanswered::exit`) without waiting for the thread. A panic (message and location) and a worker that vanished are
journaled `panic`. A success slower than half the plugin timeout is journaled `slow`.

The tick's `hooks` stage renames the journal to `hook-failures.ingesting.jsonl` (a failed rename waits for the next tick),
turns each line into an event and deletes the file; a leftover `.ingesting` file goes first. `hook-slow` is a `slow` line,
`hook-failed` any other, with actor `hook`, the session's task, the line as data (its `at` included); a malformed line
becomes `hook-failed` with kind `unreadable`. At most 200 events per tick; the rest is one `hook-journal-capped` event with
a `count`.

The finding `hook-failing` stands while a `hook-failed` event falls in the last 30 minutes (detail: counts by kind and hook
event, newest error and its build) and clears after 30 quiet minutes; it is a failure, so it pushes under
`[notify] push = "failures"`. Doctor's `hook-failures` check fails on a `hook-failed` event in the last hour, warns on one in
the last 24 hours, and lists the 7 days by build version and kind with the `hook-slow` count and the journal lines still
waiting (`docs/decisions/2026-12-18-hook-failures-journal.md`).

## Store migrations

A store migration is one file in `crates/store/migrations/`: 0001 to 0083 are `NNNN_<slug>.sql`, every later one is
`<YYYYMMDD>t<HHMM>_<slug>.sql`, its UTC creation time (`date -u +%Y%m%dt%H%M`). `crates/store/build.rs` lists the folder into
`MIGRATIONS` (name and SQL), numbered ones first, then by name; a name of another shape or a number used twice fails the
build. Nothing else is edited to add one, unless it rebuilds a table other tables reference: then `REBUILDS` in
`store/src/migrate.rs` names it.

The table `schema_migrations` (`name`, `applied_at`) records each applied migration in the transaction that runs it and
raises `user_version`, which is the count of applied migrations. A store from before the names has only the count N; the
first open by a build that may migrate it records the first N numbered names, with an empty `applied_at` and an unchanged
version, so the release before still opens it. `migrate` applies every known migration without a row, in list order, so one that landed late with an
earlier name still runs. `schema N` in `--version`, `doctor`, update, rollback and the backup names compare counts: releases
follow `master` and migrations are never removed or renamed once merged, so a later release always knows more. Reading a
store's version checks its names first (below).

`scripts/migration-numbers.sh` in `check.sh` checks the numbered files (no duplicate, no gap) and, against the local
`origin/master` (a missing ref only prints a note), refuses a new numbered file and a new timed one that sorts
before the newest there or is dated in the future, and prints the `git mv`; it also refuses a branch that removed or renamed a
migration of the commit it forked from. Two migrations can still clash in meaning: a table
rebuild with a fixed column list drops a column another task just added, with no text conflict, and when it landed late only on existing stores. Tests build a store of an
earlier version with `headwork_store::testing::store_before(conn, "<name>")`
(cargo feature `testing`; `docs/decisions/2026-12-26-store-migrations-by-name.md`).

## Opening the store

`Store::open` migrates a store behind its schema (after a copy to `backups/`); `Store::open_with(path, Migrate::Refuse)`
reads the version through a read-only connection first and returns `StoreError::MigrationRefused { found, known }`
when the store is behind, before the copy, before WAL and before any write; a store at the schema opens as it is, without recording
names it lacks, a missing file is created. Every open and `Store::schema_of` refuse a store with a migration this build does
not know, before the copy and any write: `SchemaTooNew`, whose `cause` is `Unknown` (a name, at
any count), `Ahead` (a higher count and no unknown name) or `Unnamed` (a count the names and the numbered migrations do not
explain). The way out is the build that applied it, a release that has it, or `headwork restore <copy>`; `headwork update` opens
the store first, so it cannot help. `SchemaNamesDisagree` is a count lower than the names: restore a copy. `Home::open_store` picks the policy with `home::migration_policy(default home,
sandbox, test scratch, running is installed)`: `Refuse` only for the default home (`~/.headwork`, compared as resolved
paths) run by a program that is not the installed one (`~/.local/bin/headwork`, compared with `install::same_file`).
Every opener of the live store goes through it (`ops/gate.rs` too); `open_read_only` and `Store::schema_of` never migrate.
`Home::with_whereabouts` is the test seam for the default folder and the two programs, and `HEADWORK_REFUSE_IN_SCRATCH=1`
makes a home under `target/tmp` count as the default one, for the CLI test (`tests/installed_only.rs`). `headwork update`
smoke-tests the new build's `doctor` on a scratch home, a home that is not the default one, where `doctor` migrates the
copy only under `HEADWORK_DOCTOR_SMOKE=1`. Decision: `docs/decisions/2026-12-10-installed-only-migrates.md`.

## PR comments

Epic #501: the user comments on a task's pull request and the task's agent answers. The tick reads and records the comments; a live worker is handed each counting one, answers it with `pr_reply`, and an unanswered one holds the stop, `done` and an auto-merge.

- **Which comments count.** A comment counts only when it is the user's and addressed to the agent (`core::pr_comments::counting`, pure; the first reason that fails is the skip reason, in this order: own, `marked`, `bot`, `stranger`, `unaddressed`, counts; the author must be among `[pr_comments] users`, compared without regard to case). It is addressed when its body starts with one of `[pr_comments] agent_prefixes` (default `["agent:"]`; without regard to case, after leading whitespace; `> agent:`, `agentic:` and a mid-body `agent:` do not match) or carries `<!-- headwork:for-agent -->` anywhere (`FOR_AGENT_MARKER`; an empty prefix list leaves only the marker, an empty prefix is refused). `AGENT_MARKER` (`<!-- headwork:agent -->`) stays headwork's own marker. A review thread comment is also addressed by inheritance (`core::pr_comments::decide`, in the order the host lists them): when an earlier comment of its thread counts (an inherited one included, so plain replies chain) or is headwork's own, or when the body of its review counts. A conversation comment (kind `issue`) and a review body never inherit, not even a reply to a `pr_reply` posted in the conversation. Every other comment of the user's is stored and skipped as `unaddressed`; it holds nothing, is never delivered, and `comment list` shows it only with `--all` (`docs/decisions/2026-12-21-pr-comments-addressed.md`).

- **Reading.** The tick lists, then reads in batches (`docs/decisions/2026-12-11-pr-comments-batched.md`): `GitHost::pr_activity_first(&[(repo, floor)])` lists the first page of every repository of a host in one aliased `gh api graphql` call (up to 10, a failing alias fails only its repository; `docs/decisions/2026-12-19-pr-comments-one-listing-query.md`), and `GitHost::pr_activity(repo, since)`, which a repository whose first page does not reach its floor pages on with, is one `gh api graphql` call per page of 100 listing a repository's pull requests newest change first (`number state updatedAt mergedAt closedAt`), and `GitHost::pr_comments_many(repo, numbers)` reads up to 20 pull requests in one aliased query (`COMMENTS_BATCH`), returning each one's `updatedAt` and comments, or none for one whose lists need a second page or that the host does not know. `GitHost::pr_comments(url)` is the paged read of one pull request that such a one falls back to: it makes one `gh api graphql` call per connection page and reads its conversation comments, its reviews that have a body and its review threads (`id`, `isResolved`, `path`, `line`, and their comments), each with the host's node `id`, `databaseId`, author login, body, creation time and `lastEditedAt` (a thread comment also its review's `id`). Each list is read to its first 100. `GitHost::current_user()` is `gh api user`. `FakeGit` answers from `set_comments`, `set_activity`, `set_long_pull`, `set_user` and the `set_comments_down` and `set_batches_down` switches, and counts `listings()` and `batches()`.
- **Storage.** Migration 0065 adds `prs.comments_updated_at`, the host's `updatedAt` at the last successful read of a pull request's comments, and `machine.pr_window_read_at`, when the whole window was last re-read. Migration 0060 adds `pr_comments` (one row per comment, unique per `prs` row and `gh_id`, the node id) and `machine.gh_login`, the signed-in login, asked of the host once and kept. Besides the brief's columns, a row has `database_id` (for REST replies), `resolved` (its thread's state at the last read) and `skipped`: none for a comment that counts, else why it does not (`own`, `marked`, `bot`, `stranger`, `unaddressed`; migration 0077 adds the last by rebuilding the table). The state of a counting comment is derived: `answered_at` set is answered, else `delivered_at` set is delivered, else new. A comment already stored keeps its states; `resolved` follows the host. Migration 0077 also adds `edited_at` (the host's `lastEditedAt`; NULL while never edited, `''` on a row from before the column, meaning not read since) and `review_id` (the review of a thread comment, for inheritance). `Store::record_pr_comment` recounts a stored comment only when it is not own, not answered and not `user`-dismissed, and only when `edited_at` is set and differs from the host's, or when the stored verdict is `unaddressed` and the read now counts it (an address it inherits). It never recounts because the verdicts merely differ, so rows from before the upgrade and a change of `users` keep their verdicts, and a `''` row adopts the host's value silently. A recount updates the body and `edited_at` and logs `pr-comment-recounted` (`comment`, `from`, `to`) when the verdict changes; `unaddressed` to counting also clears `delivered_at` and logs `pr-comment-seen`, so the comment arrives as new; counting to a skip reason releases its holds. An answered comment keeps its text. An edit of the text of a delivered, unanswered counting comment that stays counting is delivered again as new (`pr-comment-seen`). `Store::mark_comment_own(pr_id, gh_id)` marks a comment headwork posted itself and leaves a placeholder row when the tick has not read it yet; the next read fills it in.
- **Config `[pr_comments]`.** `users`: the logins whose comments count; empty (the default) means the `gh api user` login. `agent_prefixes` (default `["agent:"]`): the words a comment starts with to be addressed to the agent; an empty list leaves only the `<!-- headwork:for-agent -->` marker, an empty string is refused, and a change of the list promotes stored `unaddressed` comments the next read counts. `after_merge_days` (default 14): how long after it merged or closed a pull request is still read. `relaunch_per_day` (default 3): how many times a day the tick relaunches one task for its undelivered comments; 0 turns relaunching off.
- **Tick.** After `type_new` the stage also runs `relaunch_ended` and `follow_up` (section "Comments with no live session"). The stage `pr_comments` runs right after `pull_requests` (`ops::pr_comments::poll`). The window is every recorded pull request that is open, or merged or closed within `after_merge_days` of its `merged_at` (of its last look when the host gave no merge time), whatever its task's state, closed tasks included. Per repository one listing (paged to the oldest stamp of the window, or to the repository's watermark less 10 minutes when that is newer: `pr_listing_marks.listed_through`, migration 0071, the newest `updatedAt` seen by a pass in which every page and read of the repository succeeded, ignored on the daily pass; unbounded while a window row has no stamp; `docs/decisions/2026-12-19-pr-comments-listing-watermark.md`) says which window pull requests changed: those whose host `updatedAt` is newer than their stamp, or that have none, are read, and the whole window once a day (`machine.pr_window_read_at`, set only after a pass without a failure), live tasks' pull requests included; a live task's pull request is read only when the listing shows it changed, or its repository could not be listed, so a change the host does not stamp, such as a thread resolved by hand, waits for the daily read (`docs/decisions/2026-12-21-lighter-pr-comments.md`), batched 20 to a request; a pull request two tasks record is read once and stored under both rows. The stamp is set after a successful read only, so a failed one is read again next pass. A row of a closed task that the listing contradicts (state, merge time, no date) is settled: `Store::settle_pr` updates it, a pull request that is over gets its merge or close time as the time the window counts from, one `pr-state-settled` event holds the old and new state, and no task changes and no finding is raised; one that thereby leaves the window is not read. A new counting comment is logged as `pr-comment-seen` (the comment row, pull request, kind, author, file and line). A failing read is a `tick-error` finding (`pr-comments:<task id>:<url>`, `pr-comments:list:<repo url>` for a listing, or `pr-comments:user` when the login cannot be asked) and the other pull requests are still read.
- **Dismissed comments.** Migration 0068 adds `pr_comments.dismissed` (`gone`, `resolved` or `user`; `core::pr_comments::Dismissal`) and `dismissed_at`. A dismissed comment still counts as the user's but holds nothing: `task_pr_comments`, `unanswered_pr_comments`, `new_pr_comments`, `tasks_with_new_pr_comments`, `new_pr_comments_on`, `pr_comment_counts`, `orphaned_pr_comments`, `digest_pr_comments` and `pr_comment_relaunch_allowed` leave it out, so the Stop gate, `done`, `merge-auto-comment`, delivery, relaunch and the digest ignore it. `item_show`, `backlog show` and `comment list` still list it, as `dismissed (<reason>)`. After a complete, successful read of one pull request the tick calls `Store::reconcile_pr_comments(pr_id, seen, actor)`: a counting, unanswered, not-own comment the read lacks becomes `gone` (`pr-comment-gone`); a `gone` comment a read sees again is cleared (`pr-comment-back`). A failed read changes nothing, and own placeholder rows are never touched. A counting, unanswered `thread` comment whose thread is resolved at the read becomes `resolved` (`pr-comment-dismissed`, reason `resolved`) and is cleared (`pr-comment-back`) when the thread is unresolved again; an outdated thread keeps counting. A `user` dismissal is never cleared by the tick (`docs/decisions/2026-12-17-pr-comments-gone-dismissed.md`).
- **Where it shows.** `headwork backlog show` and `item_show` list the counting comments under "PR comments" (JSON `comments`) with their state; `headwork board` adds `PR comments 2 new, 1 delivered` to a task's line (JSON `pr_comments` with `new`, `delivered`, `answered`).

### Delivery and holds

A counting comment is delivered once; `delivered_at` is set by whichever channel shows it first, and `pr-comment-delivered` (comment row, pull request, `via`: `stop`, `wait` or `line`) is logged. A worker task in working, in_review or merged gets it (`core::pr_comments::takes_comments`, asked by the Stop hook, the wait and the typed line alike); a review task never does. Only the calling task's own comments are handed over: a wait with no registered task, or on another task, delivers nothing. Three channels, by where the session is:

- **Mid-turn: the Stop hook.** `stop` reads the task's undelivered comments and, when the stop would otherwise pass the plain-question check, refuses it under the rule `stop-pr-comment` (mode `Enforce`, because the refusal is the delivery). The reason lists each comment: author, pull request, file:line, body, comment id (`pr_reply <id>`) and thread id. The comment counts as delivered only when the hook really refuses the stop (`HookReply::refused`, in either form), so a shadow or a spent `MAX_BLOCKS` delivers nothing and another channel gets it.
- **Sitting on `headwork wait`.** A wait on a pull request (`--pr`, `--checks`, by URL, or by number among the task's recorded ones) or on a task (`--task`) looks in the store before each `gh` look for an undelivered comment of that pull request or task. It prints the comments, marks them delivered and exits 3 (`EXIT_COMMENT`); the worker answers and runs the wait again. The tick stays the only reader of `gh` (`docs/operations.md`, "Waiting in the background"; `docs/decisions/2026-12-09-pr-comment-delivery.md`).
- **Idle at the prompt: a typed line.** The tick stage `pr_comments` ends with `ops::pr_comments::type_new`: for each task with an undelivered comment whose session is live and whose pane shows the idle prompt (`watch::idle_prompt`, as the line of a quiet worker needs), it types `headwork: PR #N comment from <user>: [<file>:<line> ]<body> (pr_reply <id>)` (the body on one line, cut at 600 characters, at most 5 lines a tick) and Enter, and marks each comment delivered. A busy pane or a missing surface leaves the comment new for the next look or channel; a refused `send_text` too, as a `tick-error` (`pr-comment-line:<session>`). The comment is marked delivered once the line is typed, also when Enter then fails, which is the same `tick-error`. The step is not a `TickStage`: it delivers a comment, it guards nothing.
- **Held comments.** `type_new` logs `pr-comment-held` (`comments`: the row ids, `reason`, `detail`) when it holds a task's waiting counting comment back. Reasons: `state` (task state or `review`), `no-session`, `session-ended`, `no-surface`, `busy` (detail: the phrase), `draft` (detail: the prompt line's text, cut at 60 characters), `no-prompt` (no input line, or the trust dialog). One event per task and reason: the next pass logs again only when the reason changes or the waiting comments change. The digest line adds `, held: <reason>` from the newest such event. A pane that cannot be read is a tick error, not a hold.
- **What counts as idle.** `TerminalHost::read_screen` returns a `core::watch::Screen` (`text`, optional `Cursor { line, column }`; a host that reports no cursor leaves it `None`). `watch::idle_prompt` takes the screen: the last input line is idle when its rest is blank (U+00A0 counts) or when the cursor stands on that line right after the marker (the rest is Claude Code's dim suggestion, not a draft); no cursor, or a cursor elsewhere, keeps the blank-rest rule. Busy phrases (`esc to interrupt`, `do you want to`, ...) count only from four lines above the last input line to the bottom (`watch::busy_phrase`), so old transcript text does not block typing (`docs/decisions/2026-12-12-idle-prompt-cursor-and-busy-window.md`).

`hook::prompt` recognises a prompt that starts with `headwork: PR #` (`core::pr_comments::is_typed_line`) as a notification, like a task notification: it supersedes no open ask, moves no task state, is not a sign that the user is at the pane (`user_prompted_within`), and counts as neither a new turn nor a finished background task (`neutral`). Its event carries `pr_comment: true`.

**`pr_reply {comment_id, body}`** (MCP, every worker): the comment must be a counting comment of the caller's own task. `GitHost::post_pr_reply(url, thread, body)` posts the body with `\n\n<!-- headwork:agent -->` appended: a reply in the review thread (GraphQL `addPullRequestReviewThreadReply`) for a `thread` comment, a conversation comment (`POST repos/<o>/<r>/issues/<n>/comments`) for every other kind. It returns the new comment's node id, `Store::answer_pr_comment` stores that id as `own` (so the tick never counts it, even if the marker is edited away), sets `answered_at` (and `delivered_at` when it was never delivered) and logs `pr-comment-answered`. The worker may push a fix first and name the commit, or answer alone. There is no tool to resolve a thread: the user does. When the post fails, `pr_reply` reads that pull request again (`GitHost::pr_comments`) and reconciles it as the tick does; if the comment is gone it returns `{"gone": id, "pr": url, "left": n}` ("deleted on GitHub, nothing to answer") instead of the error, otherwise the original error. A comment already dismissed is refused with a message naming the reason.

**`headwork comment list [<task>] [--all] [--json]` and `headwork comment dismiss <id>... --note N [--json]`** (the user's): `list` shows the comments of one task or all with their state (`new`, `delivered`, `answered`, `dismissed (<reason>)`; `--all` adds the ones that do not count, as `not counting (<reason>)`, e.g. `not counting (unaddressed)`). `dismiss` marks counting, unanswered, undismissed comments `user` and logs `pr-comment-dismissed` with the note. `comment` is in `ADMIN_COMMANDS`, so a worker's `headwork comment ...` is refused under `worker-admin`; the console and desk may read with `comment list`. No MCP tool dismisses.

Holds, while a counting comment has no `answered_at`:

- the Stop gate does not let the worker stop: a new comment is delivered by the refusal (`stop-pr-comment`), a delivered one is refused as `stop-unfinished` ("n comment(s) ... not answered", unless the turn asked with `AskUserQuestion`: this rule reads the turn-wide `asked`, not the `ask_open` of the three ways out) whether or not a wait runs or the task reported; only an open `AskUserQuestion` since the last prompt excuses it. The three-block limit still lets a session out;
- `done` (the checked close) is refused with `pr-comment-unanswered` and the comments;
- `gh pr merge` or `headwork wait --merge` of a task on `merge: auto` is refused under `merge-auto-comment` (`MergeAsk::Comments`, or `CommentsUnread` when the count cannot be read; mode `Enforce`) until every comment has its `pr_reply`. An earlier `Merge` answer does not release it, since the comment may be newer than the answer.

**`pr-comment-raw`** (mode `Enforce`, workers; it was `Log` until 2026-12-17, with 4 would-deny hits in 14 days, all correct `resolveReviewThread` refusals): refuses `gh pr comment`, `gh pr review`, and `gh api` calls that post a comment or resolve a thread: a POST (`-X POST`, or fields without a method) to an endpoint ending in `/comments` or `/replies`, or a GraphQL mutation among `addPullRequestReviewComment`, `addPullRequestReviewThreadReply`, `addPullRequestReview`, `addComment`, `resolveReviewThread`, `unresolveReviewThread`. A raw post has no marker and no own id, so the tick would read it as the user's. The reason points to `pr_reply`.

Comments with no live session (a parked task, an ended in_review session, a closed task) are handled by the section "Comments with no live session" below.

### Comments with no live session

A counting comment whose task has no session to receive it waits in the store, and the tick stage `pr_comments` (after `type_new`) acts on it as follows. Both are in `ops::pr_comments`.

- **Parked or interrupted task.** The comment stays undelivered. `launch` reads the task's undelivered comments (`Store::new_pr_comments`) and `launch::first_prompt_with` adds one sentence to the first prompt of a resumed or fresh session: each comment's pull request, row id (the id `pr_reply` takes), author and the first 200 characters of its body. A new task's prompt never carries it. The Stop hook then delivers the comment in full, as for any live session.
- **Interrupted from in_review, PR still open.** A session the user ended (`SessionEnd`) leaves its task `interrupted` with `state_before_park = in_review`, and the tick's auto-resume leaves it alone. `relaunch_ended` resumes such a task through `resume::resume_interrupted` (`launch --fresh`: the brief, the recap, the comments in the prompt) when it has a counting undelivered comment and an open pull request, no slot refusal, and the machine is in normal mode. A task parked, dropped, closed or working is never touched. Caps (`Store::pr_comment_relaunch_allowed`): none since the newest undelivered comment was seen (one relaunch per burst), and fewer than `[pr_comments] relaunch_per_day` (3) `pr-comment-relaunch` events in the last day. The event carries the comment rows and the outcome; a failed pane is a tick error.
- **Merged or closed PR, task closed.** `follow_up` takes the counting undelivered comments of a pull request that is not open whose task is `closed` and was not dropped (`Store::orphaned_pr_comments`; the pull request is inside `after_merge_days`, because only polled pull requests have new comments). It files one backlog item in the task's project, owned by the agent, with a one-line text that quotes the comment and names the pull request, a brief (the comments in full, the new branch and pull request, `pr_reply <id>`, never resolve), the task kind `code`, and the notes `Follow-up of pull request <url> of task <name>` and `Follows #<old item>` when the old task had an item. It logs `pr-comment-followup` (`pr`, `item`, `comments`), spawns the task as an item spawn (`MoveVia::Spawn`), and routes the comments to it. A closed task is never reopened.
- **Routing.** Migration 0060 also adds `pr_comments.routed_task`. Every query that asks "the task of a comment" reads `COALESCE(routed_task, prs.task_id)`, so the Stop hook, `headwork wait`, the typed line, `pr_reply` and the counts of the follow-up task see its comments, and the old task no longer does. `pr-comment-routed` is logged.
- **One item per pull request.** While the newest follow-up item of a pull request (`Store::pr_followup_item`) is open, later comments on that pull request are routed to its live task (nothing more is filed meanwhile; an item whose task was lost starts again for a comment that task never had, or by the user, and never for the same comments). Once it is done or cancelled, a new comment files a new item.
- **Digest.** A counting comment neither delivered nor answered for more than 6 minutes (just over one tick) is listed by `Store::digest_pr_comments` as `pr comments <task>: <n> not delivered (waiting <age>)` under "Needs you", except for a dropped task.

## Doctor: config refusals

`headwork doctor` has one check per refusal that a bad `~/.headwork/config.toml` value can trigger, so the mistake shows before it refuses work (backlog #635, `docs/decisions/2026-12-11-doctor-config-refusals.md`). The pure checks are `Config::lint` in core (`config_lint.rs`); the ones that need the disk or git are `crates/headwork/src/ops/doctor/config_refusals.rs`, through `Probe` and the home. All run after the `config` check and only when the config loaded. Each is `ok` with a short detail, or names the key and the fix. A Fail is only for a value that breaks every task of a kind or project.

| Refusal (rule id or site) | Check id | Status when not ok |
|---|---|---|
| `ModelNotAllowed` (`admission.rs`): `models.default`, `models.by_kind`, `reviews.lead_model`, `console.model` outside `models.allowed` (an empty `allowed` allows every model) | `models-allowed` | Fail |
| main-only and must-be-worktree kinds, `epics.kinds`, Start now, `extra_writable[].kinds`, `reviews.flows` keys naming an unknown kind; `epics.kinds` without `explore`; empty `start_now_kinds`; an `extra_writable` entry with no `kinds` (blocks every epic child) | `kinds-known` | Warn; `epics.kinds` without `explore`: Fail |
| `user-only`: a bare common program as a pattern | `user-only-scope` | Warn |
| worktree creation fails (`main` not a git repository, `worktree_path` on a missing folder) | `project-main` | Fail |
| delivery-skill rule and merge-ask guards (`deliver`), worktree creation and removal scripts | `project-scripts` | Fail; when it cannot tell: Warn |
| `worker-push-repo`, `RepoNotAllowed` at close: `allowed_repos` lacks the origin | `allowed-repos` | Fail; origin unreadable: Warn |
| `worker-edit-outside`, `worker-git-outside`, `reviewer-write`, `explore-write`, `explore-no-report`: a path that does not exist | `writable-paths` | Warn |
| `worker-read-only` covering the whole main checkout | `writable-paths` | Fail |
| a review that cannot start: `reviews.flows` names no flow | `review-flows-named` | Fail |
| `gate run` without a slot: `gates.dir` | `gates-dir` | Warn |

Policy values are not mistakes and get no check: `enabled = false`, `merge = "human"`, `fable_needs_user`, `leads.ask_before_close`; `epics.max_parallel = 0` means no limit.
