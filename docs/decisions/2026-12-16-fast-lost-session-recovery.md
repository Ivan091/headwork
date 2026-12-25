# 2026-12-16: lost sessions are found and resumed in the fast pass, by the process table alone

Replaced for tasks by `2026-12-25-headwork-asks-the-user.md`: one reopening, then a question. The `machine-loss` event stays for jobs.

## Problem

On 2026-12-16 the Zellij session `headwork` was deleted at about 18:47 UTC and took #795, #796 and #797 with it. `lost_sessions` and
`auto_resumes` are slow stages, so the full pass marked them interrupted only at 18:53, and the resume needed a later full pass
(`[tick] every_s` = 300, a full pass takes 30-55 s here and once took 275 s, so passes land every 5.5-10 minutes). Recovery took more than ten
minutes. The fast pass (`fast_s` = 60) never looked.

## What the stages cost

- `lost_sessions` asks, per running task, `lost::local_cause` first: the recorded state of the session and `session_procs::runs` on the launcher
  (or `claude`). That is one `sysinfo` lookup of one pid, inside the process, no child process, no host call (`proc::identify`). Only when it
  finds nothing does `lost_cause` ask the host (`surface_present`: `zellij list-sessions` plus one `list-panes` per session, or `panes()`), and
  that is what made the stage slow.
- A deleted Zellij session kills its server and every pane process, so the launcher and `claude` of each task are gone: `local_cause` sees it
  without asking the host. A session that is gone while its launcher lives (a pane closed by hand that the launcher survives) is the only case
  that needs the host answer.
- `auto_resumes` reads the store (`tasks_by_age`, transitions, events, `may_dispatch`, `slot_refusal`) and starts a process only when a task is due
  to resume, which is what any fast stage with something due does (`queue`, `starts`). Its recap comes from `lost::mark`, which writes the
  mechanical interrupted recap in the pass that marks the task, so nothing else is needed from a slow stage. It asks the host
  to `ping` before it resumes; `ping` of Zellij is `zellij --version`, so a dead server does not fail it, and resuming starts a new session.
- The `SessionEnd` hook and the launcher's `exited` already move a task at once when `claude` exits normally. They cannot run when the whole tree
  is killed, which is the case in question, so a nudge from them does not help.

## Options

| | What | Detection | Cost per quiet fast pass | Risk |
|---|---|---|---|---|
| A | Keep both stages slow, shorten `every_s` | up to `every_s` | every slow stage more often (`gh`, `git`, disks, usage) | much more spawning for one rare event |
| B | Move `lost_sessions` and `auto_resumes` to the fast cadence as they are | up to 60 s | one pid lookup per running task, plus a host listing per task when the pid is alive: breaks "no child process when nothing is due" | `zellij list-sessions` and `list-panes` on Windows every minute, and a session vanishing mid-pass raises the `list-panes printed something unexpected` tick-error seen at 18:47:45 |
| C | A fast check that lists the host's sessions once and runs the full loss stage only when a recorded one is missing | up to 60 s | one `zellij list-sessions` (~50-150 ms on Windows) every pass | same rule broken in every quiet pass; and it adds nothing the process table does not already tell |
| D | Fast `lost_sessions` on the process table and recorded state only, host check kept for the full pass; `auto_resumes` fast | up to 60 s | in-process pid lookups only, no child process | a launcher gone a moment before its `SessionEnd` hook ran (see Guards) |
| E | Nudge from the session-end hook or the launcher | immediate | none | does not fire when the tree is killed |

## Decision: D

- `lost_sessions` and `auto_resumes` become `Cadence::Fast`. In a fast pass `lost_cause` stops after `local_cause` (recorded state, launcher,
  `claude`); the host question (`LostCause::Pane`) is asked only in a full pass, so the quiet fast pass starts no child process. The full pass
  stays the backstop for a pane that vanished under a living launcher.
- Order in the table stays: `lost_sessions` before `auto_resumes`, after `starts`, so a loss found in a pass can resume in the same
  pass when its settle has passed.
- `lost_sessions` tolerates a session that vanishes mid-pass: a host `is_gone` error from the full-pass check counts as the session being gone, not
  as a `tick-error` (the 18:47:45 error came from `panes()` listing a session that died during the call; `panes()` already skips gone sessions in
  `list-panes`, the unexpected output is the remaining window).
- `session_touches` (the keypress that keeps a new Zellij session from being deleted when the user switches away, decisions of item 102) stays slow
  but must run in the same pass as a resume that made an untouched session; otherwise a session resumed from a fast pass waits up to five
  minutes unprotected. It spawns only when an untouched session exists, so it may be fast too; the implementation ticket decides after
  measuring.

## Guards the fast pass keeps

- Parking: `lost_sessions` returns, and `lost::mark` refuses, while the machine mode is `Parking`. A park stops sessions on purpose and nothing is
  marked.
- Dispatch pause and `may_dispatch`: `auto_resumes` breaks out of its loop; a paused machine resumes nothing from any pass.
- Sessions the user ended: `lost_not_ended` requires the session to be `Gone`, not `Ended`, so a `SessionEnd` that ran first keeps its task down.
- The `claude` exit race: a task is marked only once its launcher and `claude` have been missing at two consecutive passes (the first pass records
  the miss in memory of the loop, the next one marks), so a normal exit whose `SessionEnd` hook is still running is not taken for a loss. In a
  fast loop that is 60 s; the hook's nudge makes a pass within 10 s, after the hook has already ended the session. The loss check of a full pass
  keeps the old single look when it runs on its own (`headwork tick`, `board` reconcile).
- Machine loss: two lost tasks in one pass still write `machine-loss` (`since_event` is the event id before the pass), so every task lost in that
  pass resumes 60 s after it was interrupted. A task that is lost alone keeps the cap of one `auto-resume` per 12 h.

## The settle of a lone loss: 10 minutes to 2 minutes

The 600 s settle (`AUTO_RESUME_SETTLE_S`) was written when detection took minutes and the tick ran on a timer: it let a host that was restarting,
a user closing a pane or a `claude` that crashes at once show themselves before a resume. With a fast pass:

- A crash loop is already stopped by the cap of one automatic resume per 12 h, not by the settle.
- Several sessions lost at once are the machine-loss rule's job.
- The user closing a session by hand ends it through `SessionEnd` (state `Ended`, never resumed).

So the settle only has to cover the time between marking and a stable process table. The decision is 120 s (two fast passes), a constant, not a
config key. `MACHINE_LOSS_SETTLE_S` stays 60 s: it is already below one fast pass plus the two-look guard. A user who does not want the quicker
resume pauses dispatch.

## Expected recovery

Times from the loss to the new session starting, for the 18:47 case (three tasks, machine loss) and a lone loss.

| | Now | With D |
|---|---|---|
| Found (marked interrupted) | next full pass: 0-10 min, 6 min on 2026-12-16 | next fast pass, then the two-look guard: 60-120 s |
| Three tasks lost together: resumed | the full pass after the 60 s settle: observed 10+ min | marked at 60-120 s, resumed 60 s later at the next fast pass: about 2-3 min |
| One task lost: resumed | 10 min settle, then the next full pass: 10-20 min | marked at 60-120 s, 120 s settle: about 3-4 min |

Cost: each fast pass reads one pid per running task through `sysinfo` (one refresh of one process, so tens of microseconds to a few
milliseconds on Windows), no child process; `tests/tick.rs` keeps counting spawns for an hour of fast passes and must still show none in a quiet
state.

## Implementation tickets

1. Core and tick: `lost_sessions` and `auto_resumes` to `Cadence::Fast`; pass-aware `lost_cause` (host question in a full pass only); two-look
   guard for the launcher cause; tolerate a vanishing session in the host check; `AUTO_RESUME_SETTLE_S` 120. Tests: table tests of the cadence,
   `tests/tick.rs` spawn count for fast passes with a lost session and a quiet one, a parked machine, a paused dispatch, a user-ended session.
2. Same-pass `session_touches` for a session a fast resume just created (measure first), and `docs/operations.md` ("Scheduling the tick") plus
   `docs/decisions/2026-12-10-tick-cadence-groups.md` follow-up note.
