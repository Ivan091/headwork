# Failed checks of a replaced run do not count

`headwork wait --checks` and the check state the tick stores ignore a failed or cancelled check when a check of a run with
a higher run id, of the same workflow and event, is on the same head (#1164).

- Passed, skipped and pending checks always count, whichever run they belong to: a re-run of an old run holds the wait
  while it runs.
- The order is by run id, not by start time: a re-run of an old run starts after the run that replaced it.
- A check without a run id, workflow or event (another CI, a commit status) is never ignored and replaces nothing.
- The `gh pr view` fallback gives no event, so it ignores nothing.

Why: a push followed at once by `gh pr edit` starts two `gate` runs and the first is cancelled. On PR #723 it left a
cancelled `test-linux` (its matrix never expanded) and a failed `gate` (it runs always), and the wait exited 4 on a green
pull request.

Refused:

- Ignoring only cancelled checks: the old failed `gate` stays for about 10 minutes.
- Watching only the required checks: one more GitHub call, and nothing for repositories without them.
- No second run on `edited` in `gate.yml`: fixes this repository only, and an edited base would not be checked again.
- A second look before exit 4: every cancelled run is reported later and the wait keeps more state.

Accepted gap: after the old summary job failed and before the newer run registered any check (about 3 seconds on PR
#723) a look still exits 4; run the wait again. An older real failure is also hidden when the newer run skips that job.

Known limits:

- A workflow is told apart by its name, the only identity `gh pr checks` gives: two workflow files with one `name:` on
  one event count as one, so a failure of the lower run is hidden.
- `gh pr checks` keeps one row per name, workflow and event, the one that started last. The rule assumes the jobs of a
  cancelled run start before those of the run that replaced it, as on PR #723 (every job of the first run by 15:07:22, the
  first of the second at 15:07:30).
