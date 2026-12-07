# The Zellij host (2026-12-07)

headwork gets a third terminal host, `host = "zellij"` (`crates/adapters/src/host/zellij.rs`, `docs/zellij.md`).

Why Zellij: it runs on Windows and macOS, works with any terminal emulator, can be driven by command line from a plain
shell with no GUI (`zellij -s <session> run | action ...`), starts detached sessions on demand, and has an agent inbox:
Claude Code reports Working, Needs you and Done to it, which `surface_states` reads.

Alternatives:
- WezTerm: a good CLI (`wezterm cli`), but it is itself the terminal emulator, so the user would have to leave theirs.
- Windows Terminal: no command line to read a screen, send keys, list panes or name them.
- Ghostty: macOS and Linux only, and its automation is limited to AppleScript.
- tmux: no native Windows build; it would need WSL, whose processes headwork cannot see.

Choices the design left open:
- One Zellij session is one workspace and panes are surfaces, because tabs need a client attached.
- Ids are `<session>:<n>`; the own surface comes from `ZELLIJ_SESSION_NAME` and `ZELLIJ_PANE_ID` through
  `HostKind::surface_from_env`, which replaces the one-variable `surface_var`.
- A command is aimed at one pane with `ZELLIJ_PANE_ID` in its environment, because `focus-pane-id` does not steer
  `new-pane` in a detached session; `split` therefore starts a shell with `run -d` instead of using `new-pane`.
- The label of a pane lives in one file per pane under `<HEADWORK_HOME>/host/zellij`, because Zellij keeps only a title.
- The creating process's variables are removed from the server's environment, because every pane inherits it.
