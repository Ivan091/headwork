# 2026-12-04: the role comes from the store, and worker-admin is enforced

Backlog #458 (#456 M2; `S:/Code/notes/ideas/headwork-mcp-vs-cli.md`, section 7, item 2; audit G7 of 2026-11-22). The MCP
server and the CLI took the caller's role from `HEADWORK_ROLE`, which any shell of a session can change, so a worker
could pipe JSON-RPC into `HEADWORK_ROLE=orchestrator headwork mcp --serve` and get `spawn`, `close` and `update`.

- **Role.** `Identity::resolve` (`ops/mcp.rs`) reads only `HEADWORK_SESSION` and takes the role from that session's
  row in the store, which the launcher writes before `claude` starts. `HEADWORK_ROLE` is never read; the launcher still
  sets it, for older binaries. A session the store does not know gets no role: the MCP server lists no tools, and the CLI
  acts for it as a worker (the role with the fewest rights) and refuses it a backlog write. No session is the user. The
  gate's event actor uses the same lookup.
- **Guard.** `worker-admin` refuses `headwork mcp` (in `ADMIN_COMMANDS`; the hidden `mcp-missing` fallback stays open)
  and a line that sets or removes `HEADWORK_SESSION`, `HEADWORK_ROLE` or `HEADWORK_HOME` for a headwork command
  (`NAME=...` in front, also after `time` or `sudo`, `env NAME=`, `env -u NAME`, `env -i`), a command of assignments
  alone naming one (`HEADWORK_SESSION=x; headwork mcp` changes the exported variable for the rest of the line), or
  exports, unsets or reads into one (`export`, `unset`, `declare`, `read`, `printf -v`, ...; `IDENTITY_VARIABLES`; names
  compare without case, as Windows reads them). `env` options are read as `env` reads them: `--unset NAME`, a short
  cluster ending in `u` (`-vu NAME`, `-iu NAME`, where `i` still clears every variable), and `-S`/`--split-string`,
  whose string is read again as words and also counts as changing every variable; `exec -a NAME` takes its value.
  `HEADWORK_HOME` stays open on a line that runs `headwork dash`, line-wide as in PowerShell (`export
  HEADWORK_HOME=$TMP/h && headwork dash`, `HEADWORK_HOME=$TMP/h; headwork dash`), to the dash command, assignments alone
  and builtins; another headwork command of that line still may not change it, and `HEADWORK_SESSION` and
  `HEADWORK_ROLE` never. The preview over a scratch home is an allowed pattern the `worker-dash-write` rule governs; it
  still refuses a dash over the user's real home. `worker-admin` and `worker-hook-cli` are `Enforce` in `RuleId::mode`, by
  the user's choice in this task's ask (replacing the earlier choice to keep `worker-hook-cli` shadow). Shadow data
  before the switch: 11 `worker-admin` would-denies in 30 days, all real (workers running `spawn`, `install`, `update`).
- **Hidden denies.** A line's denies are now gathered across all its commands and the enforced one is reported first,
  so a shadow rule's deny of an earlier command (`cargo check && headwork mcp`) no longer lets an enforced deny of a later
  one through.
- **Hidden headwork commands.** The reader now finds a headwork command behind a launcher and checks it as written:
  `cmd /c` (`//c` from Git Bash), `powershell`/`pwsh -Command`, `Start-Process` (`saps`, `start`; the file and
  `-ArgumentList`) and `Invoke-Expression` (`iex`), with the launcher's own environment changes carried in; PowerShell's
  `& $env:HEADWORK_EXE` and `${env:HEADWORK_EXE}` count as headwork; and `cargo run -p headwork spawn ...` without `--`
  passes its trailing words to the binary as cargo does (options of cargo's and their values skipped; `--example` names
  no headwork). A shell fed from stdin (`echo ... | bash`, `bash -s`, `sh <<'EOF'`, a bare `cmd` or `powershell`) on a
  line that names headwork anywhere, here-document bodies included, is refused whole, since the reader does not parse
  what it runs.
- **PowerShell.** A worker's PowerShell line was checked only by the dashboard rule, so `headwork spawn` there passed
  every guard. It now gets the same per-command checks as Bash on the commands the Bash reader finds in it (`user-only`,
  `worker-admin`, `worker-backlog-cli`, `worker-hook-cli`), and any line that names `HEADWORK_SESSION`, `HEADWORK_ROLE`
  or `HEADWORK_HOME` (without case) is refused outright, since PowerShell writes a variable in too many forms to list
  (`${env:NAME} = ''`, `Remove-Item Env:\NAME`, `Set-Content env:NAME`, `SetEnvironmentVariable`, `@{NAME=...}`).
  Workers use Bash, so a read is refused too: `echo $env:HEADWORK_SESSION`, allowed by the first version, is now denied.
  `HEADWORK_HOME` stays open on a line that runs `headwork dash`.

Threat model. The guards stop a session's mistakes and casual forgery, not an adversary running as the same OS user.
Gaps that stay: what the shell reader does not see into (`eval`, `source` or `.` of a file, a script file it writes and
runs, `python -c`, `xargs`, `powershell -EncodedCommand`, a variable holding the program) can set `HEADWORK_SESSION` to
another session's id, which is readable in the store, or write `state.db` directly. The stdin-shell check reads the
line's text, so it also refuses a harmless pipe into `bash` on a line whose paths hold `headwork`. Closing those
would take proof of the caller's process (the session's recorded `claude` pid as an ancestor of the server), left for
later. A worker testing headwork against a scratch home uses `cargo test`, since `HEADWORK_HOME=... headwork` is refused.
