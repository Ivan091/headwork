# 2026-12-21: replace autoupdate with a reminder; the desk and the console update on ask

Decided with backlog item #122.

- **No automatic install.** The close of a task of `[update] project` starts no `headwork update`, and the tick's poll
  starts none. `ops::close::update_after_close`, `close_args` and `CLOSE_WAIT_MIN` are removed; `TriggeredBy` is now `desk`
  or `console`.
- **A reminder.** The tick's poll (`poll_due`, `poll_min` unchanged) asks GitHub only for the newest release
  (`ops::update::remind`, through `ReleaseWatch`) and raises the standing finding `update-available`, key
  `update-available:<tag>`, when it is newer than the installed build. The key makes it one notification per release;
  a poll that finds the same release raises nothing new, and the finding is shown in the digest at once. It clears when
  the installed build catches up and is replaced when a newer release appears. A dev build gets none.
- **On ask.** The `update` MCP tool, for the desk and the console only, starts the same detached `headwork update` and logs
  `update-triggered` with `by`. `--to` is not exposed. The rules say to call it only when the user asks in their own
  words. The CLI form from a desk or console Bash line stays refused (`desk-admin`, `console-admin`); the refusal names the tool.
- **Config.** `[update] enabled` keeps its name and now turns the reminder on or off, default `false`. No key is renamed,
  so no config migration is needed; a by-hand or by-tool update runs whatever it says. `project` and `poll_min` are unchanged.
- **Kept.** `update-failed` and its notification, the smoke run, the hot-reload safety and `--wait`.
- **Migration.** `migrations/2026-12-21-update-reminder.toml`, a `confirm` note: a machine with `enabled = true` no longer
  updates itself.
