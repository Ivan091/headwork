# 2026-12-04: the role comes from the store, and worker-admin is enforced

Backlog #458 (#456 M2; `S:/Code/notes/ideas/headwork-mcp-vs-cli.md`, section 7, item 2; audit G7 of 2026-11-22). The MCP
server and the CLI took the caller's role from `HEADWORK_ROLE`, which any shell of a session can change, so a worker
could pipe JSON-RPC into `HEADWORK_ROLE=orchestrator headwork mcp --serve` and get `spawn`, `close` and `update`.

- **Role.** `Identity` (`ops/identity.rs`) reads only `HEADWORK_SESSION` and takes the role from that session's row in
  the store, which the launcher writes before `claude` starts. `HEADWORK_ROLE` is never read; the launcher still sets it,
  for older binaries. A session the store does not know gets no role: the MCP server lists no tools, and the CLI acts for
  it as a worker (the role with the fewest rights) and refuses it a backlog write. No session is the user.
- **Fallback without a readable store.** `Identity::at` opens `state.db` read-only, never creating or migrating it. A
  named session with no store, or whose store cannot be opened or read (for example after an update that adds a
  migration), acts as a worker, never as the user; the unreadable case is told apart from an unknown session, and the
  gate prints one line saying its events carry the actor worker. `install` and `config` no longer fail on a store-open
  error for the actor's sake: `config sync`, `config rollback` and `install` already open the store read-write, so they
  take the actor from that store and the orchestrator keeps its role there. `night on|off` refuses a worker in the
  operation itself, not only in the guard.
- **Guard.** `worker-admin` refuses `headwork mcp` (in `ADMIN_COMMANDS`; the hidden `mcp-missing` fallback stays open)
  and a line that sets or removes `HEADWORK_SESSION`, `HEADWORK_ROLE` or `HEADWORK_HOME` for a headwork command
  (`NAME=...` in front, also after `time` or `sudo`, `env NAME=`, `env -u NAME`, `env -i`), a command of assignments
  alone naming one (`HEADWORK_SESSION=x; headwork mcp` changes the exported variable for the rest of the line), or
  exports, unsets or reads into one (`export`, `unset`, `declare`, `read`, `printf -v`, ...; `IDENTITY_VARIABLES`; names
  compare without case, as Windows reads them). `env` options are read as `env` reads them: `--unset NAME`, a short
  cluster ending in `u` (`-vu NAME`, `-iu NAME`, where `i` still clears every variable), and `-S`/`--split-string`,
  whose string is read again as words and also counts as changing every variable; `exec -a NAME` takes its value, and
  so does BSD's `env -P altpath`. Wrappers are skipped with their own valued options: `nice -n N`, `ionice -c N -n N`,
  `stdbuf -o MODE`, `setsid`, `timeout [-s SIG] [-k DUR] DURATION`, `winpty`, `chrt [opts] PRIO`, `taskset [opts]
  MASK`. `HEADWORK_SESSION` and `HEADWORK_ROLE` are closed on any line, whatever the program: the raw text of a worker's
  line (launcher quotes included, without case, cmd's `^` dropped) is refused when it holds the name followed by optional
  `}`, `]`, quotes and blanks and a lone `=` (`HEADWORK_SESSION=x python run.py`, `set HEADWORK_SESSION=x` in cmd,
  `$env:HEADWORK_SESSION="x"` inside `powershell -Command`, `os.environ['HEADWORK_SESSION'] = 'x'` in `python -c`), and a
  removal (`env -u`, `unset`, `export -n`) is refused for any program; a Bash read stays open (`echo $HEADWORK_SESSION`,
  `[ "$HEADWORK_SESSION" = x ]`, `grep -rn HEADWORK_SESSION`), and `${NAME=x}` or `${NAME:=x}` counts as a write.
  `HEADWORK_HOME` stays open only on a line whose headwork commands are all `headwork dash` (Bash and PowerShell alike):
  there it is open to the dash commands, assignments alone and builtins (`export HEADWORK_HOME=$TMP/h && headwork dash`,
  `HEADWORK_HOME=$TMP/h; headwork dash`); one other headwork command anywhere on the line, a wrapped one too (`nice
  headwork config sync`), closes it for the whole line. The preview over a scratch home is an allowed pattern the `worker-dash-write` rule governs; it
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
  passes its trailing words to the binary as cargo does (options of cargo's and their values skipped, cargo's global
  options before `run` too: `+toolchain`, `--color`, `-C`, `--config`, `-Z`, `--lockfile-path`, `--manifest-path`;
  `--example` names no headwork). A launcher's single command-line word is read again with its backslashes kept, as cmd
  and PowerShell do not escape with them (`cmd //c "C:\...\headwork.exe close x"`), cmd's `^` carets dropped (`cmd /c
  head^work mcp`); several words are read as they are (`cmd //c bash -c "headwork ..."`), and `Start-Process` keeps
  its `-FilePath` whole. A shell's `-c` is found in any short option cluster (`bash -lc`, `-ec`, `sh -xc`), and its
  valued options (`-o name`, `+O name`, `--rcfile f`) are skipped as bash skips them. A launcher or `bash -c` nested past
  four levels, and `powershell -EncodedCommand` (any prefix: `-enc`, `-ec`, `-e`), are refused outright, as the reader
  cannot see what they run. A shell fed from stdin (`echo ... | bash`, `bash -s`, `| bash -o pipefail`, `| bash +x`,
  `sh <<'EOF'`, a bare `cmd` or `powershell`, `pwsh -Command -`, `powershell -File -`, an `iex` with no argument fed by a
  pipe) on a line that names headwork anywhere, here-document bodies included, is refused whole, since the reader does
  not parse what it runs; `bash --version` and `bash --help` read nothing.
- **PowerShell.** A worker's PowerShell line was checked only by the dashboard rule, so `headwork spawn` there passed
  every guard. It now gets the same per-command checks as Bash on the commands the Bash reader finds in it (`user-only`,
  `worker-admin`, `worker-backlog-cli`, `worker-hook-cli`), and any line that names `HEADWORK_SESSION`, `HEADWORK_ROLE`
  or `HEADWORK_HOME` (without case) is refused outright, since PowerShell writes a variable in too many forms to list
  (`${env:NAME} = ''`, `Remove-Item Env:\NAME`, `Set-Content env:NAME`, `SetEnvironmentVariable`, `@{NAME=...}`).
  Workers use Bash, so a read is refused too: `echo $env:HEADWORK_SESSION`, allowed by the first version, is now denied.
  `HEADWORK_HOME` stays open only on a line whose headwork commands are all `headwork dash`. The PowerShell line is read
  with its backslashes kept, so `C:\...\headwork.exe spawn` names headwork there too.

Threat model. The guards stop a session's mistakes and casual forgery, not an adversary running as the same OS user.
Gaps that stay: what the shell reader does not see into (`eval` of a built string, `source` or `.` of a file, a script
file it writes and runs, `xargs`, a variable holding the program, PowerShell's backtick escapes) can run headwork
unseen, and the name of an identity variable spelled so the text scan misses it (`HEAD''WORK_SESSION=x`, string
concatenation in `python -c` or PowerShell, `os.environ.update(...)`, `putenv`) can set `HEADWORK_SESSION` to another
session's id, which is readable in the store; a process can also write `state.db` directly. The text scans err the
other way too: the stdin-shell check refuses a harmless pipe into `bash` on a line whose paths hold `headwork`, and the
write scan refuses a line that only names `HEADWORK_SESSION=` as data (a `grep` pattern, a here-document body). Closing those
would take proof of the caller's process (the session's recorded `claude` pid as an ancestor of the server), left for
later. A worker testing headwork against a scratch home uses `cargo test`, since `HEADWORK_HOME=... headwork` is refused.
