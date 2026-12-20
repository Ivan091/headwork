# Getting started

One page from a clean Windows or macOS machine to the first headwork task. Every command and `headwork doctor` check named here exists on master.

## Prerequisites

| Need | Why | Confirmed by |
|---|---|---|
| git | worktrees, branches, the repositories themselves | `headwork project add` (it reads the repository) and doctor `project-main` |
| `gh`, then `gh auth login` | pull requests, checks, merges, releases | doctor `gh` |
| Claude Code, then `claude` once to log in | the worker sessions | doctor `claude`, `hooks` |
| Zellij | the only terminal host | doctor `host`, `zellij-version` |
| Windows only: Git for Windows (Git Bash) | headwork runs its scripts and hooks in bash | doctor `shell` |

macOS: zsh is fine as the login shell. headwork runs its own scripts with `/bin/bash` 3.2, so project scripts must not need bash 4.

## Steps

1. **Get the binary.** Download the newest release asset from the GitHub releases of `Ivan091/headwork`: `headwork-x86_64-pc-windows-msvc.exe` on Windows, `headwork-aarch64-apple-darwin` on macOS. On macOS run `chmod +x` on it.
2. **Install it.** Run the downloaded file with `install`: `./headwork-aarch64-apple-darwin install` (Windows: `.\headwork-x86_64-pc-windows-msvc.exe install`). It copies itself as `headwork` into `~/.local/bin` (`--dir` picks another folder).
3. **Put `~/.local/bin` on PATH.**
   - macOS (zsh): `echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc`, then open a new terminal.
   - Windows (Git Bash): `echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc`; for other shells add `%USERPROFILE%\.local\bin` to the user `Path` in Windows settings.
   - doctor `path` says which `headwork` the shell finds.
4. **Register each repository.** `headwork project add <path>` for every repository, or with no path from inside it. It creates `~/.headwork/config.toml` when missing and detects every key except `main`. `headwork project list` shows the result, `headwork project remove <name>` undoes it.
5. **Check.** `headwork doctor` runs every check and exits 1 on a problem; each failing check names its fix.
6. **Install the tick.** `headwork tick --install` creates the Windows scheduled task "headwork tick" or, on macOS, the launch agent (`headwork tick --uninstall` removes it). It is your own consent step: nothing runs unattended until you run it. Doctor `tick-agent` reports the macOS agent.

Then `headwork spawn --help` starts the first task and `headwork board` shows it.

## What needs no config

A missing `config.toml` loads the defaults, and these are detected or default per machine:

- the terminal host (Zellij);
- the shell (Git Bash on Windows, `bash` elsewhere);
- the token prices of `headwork usage` (`usage.prices` is empty by default);
- each project's worktree path, new and remove commands, deliver target (`pr`) and push target.

Every key, its default and its allowed values: `headwork config reference` (`docs/reference.md`). `headwork config check` validates a file.

## Keys a machine may still set

- `machine.backup_dir`: where the daily store copies go (default `<home>/backups`);
- `layout.mode` and `layout.panes`: how task panes are laid out;
- `machine.zellij_sessions`: `task` or `project`;
- `update.enabled`: let headwork install its own releases (`docs/autoupdate.md`);
- `gates.cpu`, `gates.gpu`, `gates.dir`: how many heavy commands run at once;
- per-project policy under `[project.<name>]`: `merge`, `deliver`, `main_only`, `done_check`, `user_only`, `long_jobs` and the like.
