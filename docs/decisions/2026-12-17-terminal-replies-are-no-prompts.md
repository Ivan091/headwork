# 2026-12-17: a terminal reply in a prompt is no user prompt, and the tick touches a session once

Item 824. Eight worker sessions got `[?61;6;7;21;22;23;24;28;32;42c` as a prompt or queued input from 2026-12-17 08:58 UTC:
the Windows console host's answer to a Primary Device Attributes query (`ESC [ c`), its `ESC` lost.

Findings from probes on this machine (Zellij 0.46.1, ConPTY): the touch client reads only `ESC[6n` (answered),
`ESC[>1u`, `ESC[?996n` and `ESC[0 q` from the Zellij client, never a DA1 query; a pane's own console host answers DA1 itself
with exactly this string; and the first touch of a session with no client sends the pane's program focus-in (`ESC[I`)
and, when the client leaves, focus-out. A touch against an idle or busy Claude 2.1.351 did not reproduce the text in
six tries. The likely path is a query Claude sends on focus events whose answer reaches its prompt after the `ESC` was
read as a key; not proven.

The choices:

- `is_terminal_reply` (core `ladder`) marks a prompt that is only a terminal reply (DA1, cursor report, focus event) as a
  neutral notification, like a line headwork typed: it is no user prompt for stall statistics, does not end a turn gap, and
  does not supersede asks as `user-typed-past`.
- The tick's `session_touches` safety net touches a session once: a successful touch writes `.touched` in the session's
  label folder (removed with the folder when the session is reset). Spawn and open touches stay, as decided in
  `2026-12-16-zellij-enter-touch.md`; this supersedes that decision's "every slow pass, no markers" part. The marker is
  named `.entered`, not `.touched`, which the retired Ctrl o and Esc touch wrote without setting the flag, so old markers
  are ignored as before. Every successful touch writes it, spawn and open touches too (accepted: a touch that returned Ok
  without setting the flag is not retried). A new session (`ensure_workspace` past the live branch) removes a stale marker,
  also after a server death that left the folder. A failed marker write is a `host-touch-failed` event. This ends the touch every slow pass that sent focus events to every headless
  session's Claude every few minutes.

- A bare `[c`, `[I` or `[O` typed by the user counts as a terminal reply; accepted, nobody types them as a prompt.

Migration: none (code only).
