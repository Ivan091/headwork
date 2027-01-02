# 2027-01-02: ticket outputs from the task's own scratchpad

Backlog #1196 (epic #1184). Replaces the "Not the scratchpad" point of `2027-01-02-four-harmless-refusals.md`.

headwork still does not know a session's scratchpad folder, and does not need to: it remembers the files instead.

- The `PostToolUse` hook now runs for `Write`, `Edit` and `MultiEdit`. A successful one on a `.md` or `.txt` file that
  lies, links resolved, below the system temp folder and in a folder named `scratchpad` leaves the event `scratch-text`
  with the path, once per session and path. The text is not kept. `scratchpad_dir` of the hook input is not used.
- `item_output_add` given only a `path` reads such a file when the calling task recorded it, and only while it resolves
  inside the same scratchpad folder, which must not itself be a link. It is only read, at most 512 KiB.
- On Unix `/tmp` counts as a temp folder too: macOS puts the scratchpad under `/private/tmp`, not under `TMPDIR`.
- Still refused: another task's file, a temp file outside a `scratchpad` folder, a file made by a shell command, and a
  call with no task.
- The cost is one more hook process for each `Write` and `Edit`.
