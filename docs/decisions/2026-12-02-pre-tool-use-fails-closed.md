# 2026-12-02: the PreToolUse guard fails closed in managed sessions

The harness audit (backlog item 7) found the hooks fail open: `"${HEADWORK_EXE:-true}"` runs `true` when the variable
is unset, and a hook that exits 1, 127 or times out lets the call through. The user approved fixing it (item 9).

- The `PreToolUse` handler sets `onFailure: "block"`, which Claude Code honours from 2.1.295: an exit other than 0 or 2
  and a timeout refuse the call. Its command is `if [ -n "$HEADWORK_EXE" ]; then exec "$HEADWORK_EXE" hook
  pre-tool-use; elif [ -n "$HEADWORK_SESSION" ]; then ... exit 2; fi`: an unmanaged session (neither set) is untouched,
  a managed one without the program is refused with the reason on stderr.
- Managed means `HEADWORK_SESSION` set, the same test `headwork hook` itself makes before it reads the store.
- Only `PreToolUse` fails closed. The other hooks inject context, record events and nudge; blocking a prompt or a stop
  on their failure would wedge a session without guarding anything.
- The cost is accepted: a broken config or store now stops every tool call of every managed session. The fix is made
  from a terminal headwork did not start, and the refusal names the error.
- `doctor` gains the `fail-closed` check: it fails when a `hook pre-tool-use` handler lacks `onFailure: "block"`, falls
  back to `true`, or has no `exit 2`, and warns when `claude --version` is older than 2.1.295.
- The 15 s timeout stays; with `onFailure: "block"` a guard slowed past it by a busy store refuses one call, which the
  model retries.
