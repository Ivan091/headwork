# 2026-11-29: close when clean is the default close mode

`CloseMode::AutoWhenClean` (`auto-when-clean`) is a third value of the existing `tasks.close_mode` text column, so there is no
migration, and it is the default for every kind but `silent` and `explore`. The user chose it after 155 close asks in two
weeks (18.5 h of them overnight) and me-sim tasks left alive for days after their merge
(`notes/productivity-bottlenecks-2026-11-29.md`, items 5 and 8).

- `ops::close::close_go` gives the lead its go when the task is clean (`is_clean`): the pull request is merged (the gate is
  the required check of that merge), the newest review is done or none was planned, and there is no waiting ask, running job,
  live part or open review. A `keep` task is never clean. Otherwise the go stays missing and `done` is refused with
  `lead-close-unasked`, so the lead asks as with `confirm`. A brief that wants a question anyway spawns with `close: confirm`.
- Both closing paths take it: the lead's `done` and the tick's merged-grace close. Each logs `auto-closed` with the pull request
  URLs (`ops::close::note_auto_close`), which the digest lists as `closed for you <task>: <urls>` for 24 h
  (`CLOSED_FOR_YOU_HOURS`).
- The tick's `merged_idle` stage raises the standing finding `merged-idle:<task>` for a task still `merged` after `[watch]
  merged_idle_min` (60) minutes, with the reasons in its detail; the digest shows it at once.
- A task with no pull request is not clean, so it still asks. `confirm` and `silent` work as before; the lead rules gain
  "Close when clean", and the orchestrator rules' decision table names the new default in the same number of bytes.
- `[leads] ask_before_close = false` still turns the whole gate off, auto-close included. 60 minutes is six merged-grace periods: long enough that an ordinary report and review wait does not trip it.
- Rollback: an older binary parses `close_mode` strictly, so after `headwork update --to <old tag>` a task stored as `auto-when-clean` fails to load there. Set those rows back with `UPDATE tasks SET close_mode = 'confirm' WHERE close_mode = 'auto-when-clean'` before rolling back.
- The user's `auto` prompt in a lead's tab returns it to the default. A `Close` ask answered "Keep it open" logs `close-kept`, which makes the task unclean until a later go.
