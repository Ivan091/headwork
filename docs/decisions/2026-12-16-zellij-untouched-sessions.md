# 2026-12-16: Zellij sessions get one keypress of client input when headwork makes them

Superseded by `2026-12-16-zellij-enter-touch.md` (item 802, PR #500): the touch is now an Enter on every open and spawn;
the `Ctrl o`, `Esc` keypress, the `.touched` and `.touch-attempts` markers and the `zellij-locked` doctor check described
below are gone.

Zellij 0.46 deletes a session that never had input from a client when the user leaves it through the session manager
(`Ctrl o w`, then picking another session); there is no setting for it (upstream zellij-org/zellij#5879; PR #5889 in
0.46.1 fixed it only for resurrected sessions). headwork's task sessions never get a keypress (Claude writes, the user
only watches), so a switch away deleted them, the pty hung up, Claude ended with `SessionEnd` reason `other` and the task
was recorded `process-lost`. The console and desk survived because the user types there. A plain detach (`Ctrl o d`) never
deletes a session. Backlog item #102 holds the analysis.

Probes with the user in Zellij.app 0.46.1, plain shells only, nothing of headwork in them:

| Probe | What it got | Left through the session manager | Result |
|---|---|---|---|
| `hw-probe-102`, `-a`, `-b`, `-c`, `-e` | nothing (`attach -b`, also with `on_force_close detach`, also by a foreground client) | yes | deleted |
| `hw-probe-g` | a hidden client kept attached | yes | stayed |
| `hw-t1` | made by the app's session manager, no typing | yes | deleted |
| `hw-t2` | `attach -b`, nothing | yes | deleted |
| `hw-t4` | a hidden client during the first visit, removed before the second | twice | deleted on the second |
| `hw-t3` | the user typed `echo hi` | yes | stayed |
| `hw-t5` | `zellij action write-chars` from the CLI | yes | deleted |
| `hw-t6` | `zellij action rename-tab` from the CLI | yes | deleted |
| `hw-t7` | a short-lived pty client pressed `Ctrl o`, `Esc`, then left | yes | stayed |
| `hw-probe-c` (earlier) | `attach -b`, its only client left by `action detach` | no | stayed |

The choice: whenever headwork creates a Zellij session (`ensure_workspace`, which the task, project, resume, console and
desk paths all use) it runs a touch: a client of the session under a pty of 500 columns by 200 rows (`portable-pty`:
openpty on macOS and Linux, ConPTY on Windows; a small pty shrank the user's view to a corner in a probe), with the
`ZELLIJ*` variables removed, which presses `Ctrl o` then `Esc` once it shows in `list-clients` and then ends. `Ctrl o`
and `Esc` are a mode switch and back, client input that never reaches the pane. Not chosen: a hidden client kept
attached for the session's life (a process per session to babysit, and it counts as an attached client for `notify`),
and typing `echo headwork` into the pane (it reaches Claude's prompt). The CLI's `write-chars` and `rename-tab` do not
count as client input.

Where Zellij starts in locked mode (`default_mode "locked"`), `Ctrl o` would reach the pane, so the touch is skipped, the
event `host-touch-skipped` names the setting, and `headwork doctor` warns (`zellij-locked`). The touch reports as events
`host-session-touched`, `host-touch-failed` and `host-touch-skipped`; it never fails a spawn. Each session keeps a marker
(`.touched`, `.touch-attempts`) in its label folder under `<home>/host/zellij`. The tick stage `session_touches` touches
every live session that has a label folder and no marker, once (sessions made before this change, ones a resume brings
back, and a failed touch, at most three attempts), and leaves a session with a client attached for a later tick.

When a running task is lost and its Zellij session is gone from `list-sessions` with its label folder still there (no
headwork close), the interrupted recap and the event `host-session-deleted` say `the Zellij session was deleted (gone
without a headwork close)`. The `process-lost` event itself is written by the lifecycle transition and carries no extra
data, so the cause is its own event next to it.

On Windows the touch client must answer the terminal: ConPTY writes a cursor position query (`ESC[6n`) when it starts
and holds `zellij attach` until the answer comes, so a client that only drained its output never attached and every
touch failed after 8 s (`did not attach within 8000 ms`, backlog item #794). The client answers each query with the
cursor at the top left (`ESC[1;1R`); with it the client lists in `list-clients` at once, and `Ctrl o` and `Esc` reach
Zellij 0.46.1 (its status bar redraws after each).

Not covered here: macOS project sessions (a hidden client for tabs on the same pty) and the upstream report are separate
backlog items. Whether a touched session survives `Ctrl o w` on Windows is the user's check, after the release.
