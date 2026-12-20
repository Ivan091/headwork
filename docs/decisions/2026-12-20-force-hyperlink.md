# 2026-12-20: FORCE_HYPERLINK=1 for every claude headwork launches

The user accepted on 2026-12-20 (backlog #929) that headwork sets `FORCE_HYPERLINK=1` in the environment of every `claude` it launches, on any host, unless its own environment already sets `FORCE_HYPERLINK`. The Zellij terminal opens only OSC 8 links, and Claude Code emits them for `<file:///...>` autolinks and `[name](file:///...)` links only with that variable. The helper is `headwork_adapters::runtime::force_hyperlink`, called by `claude_command_with` (workers, leads, parts) and `session_command` (desk, console, explorer).

`rules/worker.md` gains one line asking workers to name a file as one of those two forms, never as bare text. A dashboard list of render links, Zellij config changes and me-sim's own link convention (#930) stay out. No store migration; running sessions get links after their next park and resume or restart.
