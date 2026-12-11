# 2026-12-11: `worker-admin` counts `HEADWORK_HOME` outside here-document bodies, and only before commands that run over a home

About 24 of the 34 `worker-admin` denies logged up to backlog #602 were false: a line that wrote test code or edited a file
through a here-document (`cat <<EOF > test.rs`, `python - <<EOF`) or a `sed` pattern, and named `HEADWORK_HOME` there as
text, was refused because the same line also ran `headwork gate run cpu -- cargo test`, `headwork wait` or
`headwork migrate check`. The mention count read the raw line, bodies included, and every headwork command counted as
running headwork.

- The mention count (`home_mentions` in `core/src/guard/mod.rs`, used by `unaccounted_home` and
  `writes_only_sandbox_homes`) reads the line through `shell::without_heredoc_bodies`, which takes out the bodies the
  command reader already skips (`skip_heredocs`, the same terminator reading: quotes removed, `<<-` strips tabs, `<<<`
  is a here-string). A body is data for the program it feeds, and a program the line starts cannot change the
  environment of the line's own headwork commands.
- Two exceptions keep bodies counted, because there the text can come back to the shell as a write the reader never
  sees: a body whose `<<` sits inside `$(`, backticks, `<(` or `>(` (`x=$(cat <<EOF ...); export "$x"`), and every body
  of a line with a command that loads text into the running shell: `read`, `mapfile`, `readarray`, `source`, `.` or
  `eval`, also behind `builtin`, `command` or `exec` (`cat > f <<EOF ... EOF; source f; headwork board`). A shell fed its
  script from stdin (`bash <<EOF`) stays refused by the stdin-shell check, whatever the body says.
- `unaccounted_home` asks `runs_over_home` instead of "any headwork command but `dash`": `headwork wait` does not count
  (it only polls), and `headwork migrate check` does not count: it validates a repository's notes and never locates a
  home or opens a store (`MigrateAction::Check` in `main.rs`), so the home it would see changes nothing. `headwork gate run
  <class> -- <command>` counts only when `<command>`, each word quoted and read again as a line of its own, runs over a
  home (`-- headwork board`, `-- cargo run -p headwork -- board`, `-- bash -c 'headwork board'`, a nested `gate run`);
  `gate run` execs its command directly, with no shell. A `gate run` without `--` counts.

Still refused, with table tests in `crates/core/tests/guard.rs`: a non-sandbox `HEADWORK_HOME` in front of or exported
before any headwork command, `eval` and `builtin export` writes, a write inside `bash -c`, a home change before
`headwork gate run cpu -- headwork board`, mentions after a body or on its `<<` line, a quoted or commented `<<`, and every
`HEADWORK_SESSION` and `HEADWORK_ROLE` case. `written_session` is unchanged: it still reads bodies, since a body fed to
`python` can set `HEADWORK_SESSION` for a headwork the script starts.

The fence stays a text heuristic, as before: a write put together from variables (`v=HEADWORK_; export "$v"HOME=/x`)
was never seen, and is not now.
