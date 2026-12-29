# The video flow, headwork side

me-studio decides where a scene stands between "on master" and "public" (`S:/Code/me-studio/me-studio/CLAUDE.md`, "The
pipeline report"). headwork owns one thing on top of it: the phone push of a failing hourly release. Backlog item #216.

## The phone push

`[machine] push_outbox` names me-studio's outbox (`%LOCALAPPDATA%/me-studio/studio-push-outbox.jsonl`, `<database stem>-push-outbox.jsonl`
beside the database). Absent means the tick reads nothing; `push = "none"` or a host that is down sends nothing.

The tick stage `push_outbox` reads the file and takes every parseable line after the last id sent, found by position
(`core::video_flow::new_entries`):

- A last line without its newline may still be written: it is ignored until it ends.
- A line that does not parse is skipped.
- With no cursor, or one the file no longer holds (a first run, a rotated file), only the newest line is new: older
  streaks are history, and a burst of them would be a flood.
- A missing file is quiet; an unreadable one is a `tick-error` finding.

Each new line goes out as the host notification (the notice the orchestrator's next prompt carried, and its `PushNotification` path, were removed on 2026-12-08). The cursor is the event `push-outbox-sent`,
whose `id` field is the last line sent, so no migration is needed. It moves only after the host notification
went out: a failure (a host error, the update lock busy) retries that line at the next tick, so delivery is at least
once. While the host cannot be run the cursor stays and the backlog goes out when it is back.
