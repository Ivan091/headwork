# 2026-12-16: the Zellij touch is an Enter on every open and spawn

Supersedes `2026-12-16-zellij-untouched-sessions.md` (item 802; plan on item 801).

Zellij 0.46.1 deletes the session you leave through the session manager when `terminal_command_submitted` is false and no
other client is attached (`SwitchSessionAndCloseCurrent`; #5889 exempted only resurrected sessions). Only an Enter (`\r`
or `\n`) written by a real client, not `zellij action`, into a focused terminal pane sets the flag. The earlier touch
pressed `Ctrl o` and `Esc`, which does not set it: a touched session was still deleted after `Ctrl o w` (item 795), and
task 794 was lost that way. Live test on this machine (ConPTY client, the switch done by a second client): `\r` and
`echo hi\r` kept the session, `Ctrl o`+`Esc` and `\r` with the floating `about` pane focused deleted it.

The choice, by the user: no keepalive client. `Runner::touch_client` writes `\r` instead of `Ctrl o`, `Esc`. Every
`spawn`, `ensure_workspace` and `ensure_workspace_in` touches its session, redundantly on purpose; one process touches a
session at most once a second. The `.touched` and `.touch-attempts` markers, the three-attempt limit, the locked-mode skip
(`host-touch-skipped`) and the doctor check `zellij-locked` are gone: an Enter reaches the pane in locked mode too, which
is all the flag needs. The tick stage `session_touches` stays as a safety net without markers and touches each live
session with a label folder and no client attached, every slow pass. Markers left in label folders are ignored.

The client counts as attached when `list-clients` shows one more client than before it started, so a user's client
already attached does not make the Enter go out early. `about` is closed before the touch (as `ensure_workspace` already
did). Not chosen: a client held for the session's life (a process to babysit, an exclusion in `notify`); it stays the
fallback if the Enter touch fails a later probe. Whether an empty Enter into a running Claude prompt does nothing, and
whether a touched fresh worker survives `Ctrl o w`, is the user's check after the release (`zellij_probe touch`).

Superseded in part by `2026-12-19-touch-a-session-once.md`: a session is touched once in its life, not on every spawn and open.

Superseded in part by `2026-12-17-terminal-replies-are-no-prompts.md`: the tick net touches a session once, with the
marker `.entered`.

Migration: none (code only).
