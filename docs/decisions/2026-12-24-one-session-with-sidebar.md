# 2026-12-24: one Zellij session for all of headwork, with the zj-radar sidebar

Item #1006. The user wants one place that shows every session and what each is doing.

## One session, not a tree of sessions

The ticket first asked for one session per project with `session_tree true`, so the sidebar would list the other sessions
too. The user replaced this on 2026-12-24 and 2026-12-25 with one session for everything plus the radar: a session with no
client writes nothing and drops off the other sessions' sidebars after 5 minutes (live trial). So the tree stays off, and
with `zellij_sessions = "project"` the sidebar lists only its own session's tabs.

## Decisions

- **A third `zellij_sessions` mode, `"one"`.** Every task, lead, desk and console is a tab of the session `headwork-all`, a
  project's tabs named `<project>/<title>`. Not `headwork`, which is a live project session with the old layout during the
  change. Opt-in; `task` stays the default.
- **The sidebar is a separate opt-in,** `[machine] zellij_sidebar`, so it also works with the other two modes.
- **zj-radar v0.12.0, pinned by SHA-256,** downloaded by `headwork sidebar install` into `<home>/zellij/`. headwork never
  writes Zellij's `permissions.kdl`: the user grants in the sidebar.
- **headwork sends the states itself** from the store, over `zellij pipe`, instead of the plugin's own hooks: the store
  already knows the asks and the turns.
- **Sessions are created through a client** (`attach -c ... options --default-layout`): a session made by `attach -b`
  leaves the plugin at "needs permission" for good.

## The cost

One session holds everything: if `headwork-all` ends, the desk and every worker end with it. headwork never sends it
`kill-session` or `delete-session` on a control restart or a close.
