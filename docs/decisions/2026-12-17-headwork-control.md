# 2026-12-17: `headwork control` is a CLI verb

Item 822. #821 added `headwork start`, which always opens a new desk and a new console. On Zellij with project sessions both sit as
tabs of `headwork-control`, but nothing brought the user's terminal there, and there was no short view of what runs and what
waits on the user apart from the whole `board`.

## Options

| Option | For | Against |
|---|---|---|
| A. A CLI verb, `headwork control` | Reuses `console::open`, `focus_session_of`, `status`, `kanban::wip` and the digest; works in any terminal and on every host; testable on the fake host; no new surface to keep | A snapshot, not live |
| B. A live TUI tab (ratatui, crossterm) | Live view | A second front end of the kind the console and the CLI replaced on 2026-12-12; a dependency; hard to test |
| C. A Zellij plugin | Lives inside the session | Zellij only, WASM build chain, nothing for wmux; out of scope of version 1 |
| D. Console MCP tools only | No CLI change | The console is itself one of the sessions; the user needs the entry before any session runs |

## Decision

A. `control` focuses or opens one desk and one console, prints the status block (also as `--json`) and, on Zellij with project
sessions and outside Zellij, attaches the terminal to `headwork-control` as its last step. `control --new` is what `start` did, and
`start` stays as a hidden alias. `control list` and `control focus <title>` are the only session actions; closing stays `/exit`.
The attach sits behind the adapter (`TerminalHost::control_session`, `attach_terminal`), so tests use the fake host. No migration,
no new MCP tool, no change to the console or desk rules.

A session's state is read from what the store already holds: `asking` from its own waiting mark or dialog ask, `working` when its
last hook event is under two minutes old, else `idle`.
