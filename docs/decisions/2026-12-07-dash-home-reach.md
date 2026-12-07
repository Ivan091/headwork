# The dash guard reads which `HEADWORK_HOME` reaches the dash command

Backlog #467, a follow-up of #465's review. `worker-dash-write` opened a worker's `headwork dash` whenever the line set
`HEADWORK_HOME` to a throwaway folder anywhere, so `HEADWORK_HOME=/tmp/x true; headwork dash --rotate-token` ran over the
user's home unrefused. The second gap the review named, `cargo run` without `--`, had already been closed by the
role-forgery review (`cargo_run_args` takes cargo's trailing words); tests now pin it.

## Choices

- The shell reader numbers the shells it sees. Each `SimpleCommand` carries a scope path: a pipeline's commands, a
  backgrounded one, those inside parentheses, `$(...)`, backticks or `${...}`, and those a launcher or `bash -c` starts
  get a shell of their own. `SimpleCommand::reaches` says whether an earlier command's shell-state change (`export`,
  an assignment alone, `unset`) is still in effect for a later one: its shell is the later one's or encloses it.
  Launched commands also keep the `NAME=value` words their launchers wrote (`inherited_assignments`), so
  `HEADWORK_HOME=x bash -c 'headwork dash'` stays open.
- The home that reaches the dash: its own or its launchers' assignment wins, unless `env -i` clears the environment
  after it or `env -u` removes the variable; else the earlier commands that reach it, in order.
- A session starts with `HEADWORK_HOME` exported (headwork sets it for every session), so an assignment alone
  (`HEADWORK_HOME=x; headwork dash`) counts as an export; after `unset` or `export -n` it does not, until an `export`.
- PowerShell lines are read by the Bash reader as before; `$env:HEADWORK_HOME = 'x'` (with or without blanks) counts as
  an export when it comes before the dash.
- Forms the rule does not read stay refused (it errs closed): `declare -x`, `typeset -x`, a sourced file. The rule is
  still `Log`.
