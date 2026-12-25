# 2026-12-24: Refuse to create a hidden session, and report one that exists

A Zellij session an elevated process creates has an elevated server that ordinary processes cannot reach, and `list-sessions`
may show it only by its socket id. headwork refuses to create (or to delete an exited one before creating) a session from an
elevated process while UAC is on, stops with `HostError::Unreachable` instead of making a second session of the same name,
skips such sessions in the listings over all sessions, and reports each as the finding `hidden-session` and the doctor check
`zellij-hidden`. Elevation is read from `whoami /groups`, since `unsafe` is forbidden. The name behind a socket id is read
from Zellij's own `session-metadata.kdl`, as a help only: without it the session is created as usual and noted. When two live
sessions claim one surface the newest placement keeps it (the older row loses its place, event `session-place-taken`),
because surface ids repeat between a hidden server and a new one; this replaces the part of
`2026-12-19-stale-surface-closes-another.md` that let a live row keep it. No store migration was needed. There is no
override flag.
