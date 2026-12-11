# 2026-12-11: `worker-admin` counts `HEADWORK_HOME` outside the here-document bodies of simple lines

About 24 of the 34 `worker-admin` denies logged up to backlog #602 were false: a line that wrote test code or edited a file
through a here-document (`cat <<EOF > test.rs`, `python - <<EOF`) or a `sed` pattern, and named `HEADWORK_HOME` there as
text, was refused because the same line also ran `headwork gate run cpu -- cargo test`, `headwork wait` or
`headwork migrate check`. The mention count read the raw line, bodies included, and every headwork command counted as
running headwork.

## Here-document bodies

- The mention count (`home_mentions` in `core/src/guard/mod.rs`, used by `unaccounted_home` and
  `writes_only_sandbox_homes`) reads the line through `shell::without_heredoc_bodies`, which takes out the bodies of a
  simple line: `<<` and `<<-` outside quotes and comments, the terminator read by the reader's own `heredoc_start` and
  `skip_heredocs` (quotes removed, `<<-` strips tabs, `<<<` is a here-string).
- A second scanner that disagrees with bash must never take out text bash runs, so it fails closed: the whole line counts
  when it holds a command or process substitution (`$(`, backticks, `<(`, `>(`), a `${`, an ANSI-C quote (`$'`),
  arithmetic (`((` or the legacy `$[`, where `<<` shifts), a line continuation, or a word naming `BASH_ENV` or `ENV`. Those are also the ways
  a body's text, or a file a body wrote, comes back to the shell as words (`x=$(cat <<EOF ...); export "$x"`,
  `export $(cat f)`, `env $(<f) headwork board`, `( export "$(cat)"; ... ) <<EOF`, `BASH_ENV=f bash -c ...`).
- The whole line also counts when a command loads text into the running shell: `read`, `mapfile`, `readarray`, `source`,
  `.` or `eval`, also behind `builtin`, `command` or `exec` (`cat > f <<EOF ... EOF; source f; headwork board`). A shell
  fed its script from stdin (`bash <<EOF`) stays refused by the stdin-shell check, whatever the body says.
- A body fed to another interpreter (`python - <<EOF` that sets `os.environ` and starts headwork) is no longer counted.
  That program runs in a process of its own; the headwork it starts is invisible to the guard exactly as
  `python script.py` is, and `python -c` text was never a headwork command the line ran either. The fence covers the
  headwork commands the line itself runs.
- The command reader learnt ANSI-C quotes (`$'...'`, a backslash escapes the next character), so `echo $'\' <<EOF '`
  no longer hides the commands after it from every Bash rule.

## Which headwork commands count

`unaccounted_home` asks `runs_over_home` instead of "any headwork command but `dash`":

- `headwork migrate check` does not count: it validates a repository's notes and never locates a home
  (`MigrateAction::Check` in `main.rs`).
- `headwork wait` does not count: it opens the located home's store to read its target and to register its own wait
  there. Over another home it reads that home's rows and records its wait there; it can neither act on the real store
  nor take a role in it, so the role-forgery fence of #458 has nothing to guard.
- `headwork gate run` counts whatever it runs. The brief asked for it to count only when the gated command is headwork's,
  but the review showed that `gate::run` reads the gate's slot count, slot folder and program paths from the home's config
  and records gate events in its store: a made-up home would lift the machine-wide slot limit. A `sed` or `grep` naming
  `HEADWORK_HOME` beside a gated build stays refused; a body naming it does not.

Writes stay refused as before: a `HEADWORK_HOME=` in front of any headwork command, `wait` included, or an `export` or
`unset` naming it (`check_identity_env`), only the text mention count changed. Table tests in `crates/core/tests/guard.rs`
hold the false lines (allowed) and the real catches and the review's bypasses (refused); `shell.rs` tests the stripper,
its fail-closed lines and that the stripped line reads to the same commands. `written_session` is unchanged: it still
reads bodies, since a body fed to `python` can set `HEADWORK_SESSION`.

The fence stays a text heuristic: a write put together from variables (`v=HEADWORK_; export "$v"HOME=/x`) was never seen,
and is not now.
