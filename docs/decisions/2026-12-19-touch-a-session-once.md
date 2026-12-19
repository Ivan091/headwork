# 2026-12-19: a Zellij session is touched once in its life

Supersedes the part of `2026-12-16-zellij-enter-touch.md` that says every `spawn`, `ensure_workspace` and
`ensure_workspace_in` touches its session (item 873).

## What the field data shows

29 real arrivals of the stray DA1 reply `[?61;6;7;21;22;23;24;28;32;42c` in Claude prompts since #824 (2026-12-17 15:20
to 2026-12-19 08:23, 14 sessions), read from transcripts and matched against the `events` table.

- 11 follow a logged `host-session-touched` of the pane's own session within 0.7 to 1 s.
- Most of the rest follow a spawn into the same project session by a worker's own headwork process (a review part, or
  the next task started by `done`). Its touch is not logged, because a worker's host events are not written to the store.
  The text lands in the focused pane of the touched session.
- The `/exit` cases are the same arrival, queued in a closing Claude.
- About 5 have no headwork action nearby, probably the user's own Zellij client attaching.

## What the probes showed

Zellij 0.46.1, Claude 2.1.353, Windows build 26300.

- A program in a pane that writes `ESC [ c` gets exactly `ESC[?61;6;7;21;22;23;24;28;32;42c` in its console input: the
  pane's own console host answers.
- A full DA1 reply written into a Zellij client's stdin is swallowed. Children sharing the pane's console (`zellij
  action`, `git`, `gh`, a probe spawn) leave nothing in its input.
- 52 live touches (into an input recorder and into Claude panes) did not reproduce the text. Which process sends the
  query and where the ESC is lost is not proven; Claude reacting to the client attach is the likely path.

## The choice

`terminal_command_submitted` belongs to the session and stays set, so a touch after the first one cannot help and only
risks the stray. `Zellij::touch` returns without starting a client when the session's `.entered` marker is a file, for
every caller (`spawn`, `ensure_workspace`, `ensure_workspace_in`, the tick's `touch_untouched`). A new or recreated
session removes a stale marker first, so it is still touched once, while its focused pane is the fresh first pane.
Kept: `is_terminal_reply`, the tick's safety net, the one-second debounce.

Proof: tests that fail on the old code (`a_spawn_into_an_entered_session_does_not_touch`,
`an_entered_session_opened_again_is_not_touched`, `a_project_tab_of_an_entered_session_is_not_touched`) and the manual
`zellij_probe stray <session> <surface> <touches>`, which CI does not run.

## Accepted risk and what stays open

- A session with the marker whose flag was never set (the Enter went to a floating pane) is no longer repaired by a
  later spawn.
- Arrivals with no headwork action (about 5 of 29) stay. If they continue, the next step is a Claude Code bug report (a
  DA1 reply typed into the prompt after a Zellij client attach under ConPTY), not more headwork code.

Migration: none (code only).
