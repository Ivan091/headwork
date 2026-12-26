# 2026-12-26: the fake claude of eval homes

Item #903, the fourth child of the evaluation suite (#899). `claude` is a constant resolved through `PATH`, so the only
stand-in is a program of that name found first. The parked round's proposal 6 (a Rust binary in `crates/eval`, a `PATH`
prefix for eval homes, no new config key) was taken as settled by the desk pick of 2026-12-26, as #900 recorded. Use:
`docs/operations.md`, "The fake claude".

## Choices

- **Scripts are found by the session's `-n` name**, else `default.toml`. The fake reads no store. A launch count beside the
  script picks the `[[session]]`, so a crash and the respawn after it can play different things.
- **It behaves as a well-behaved session.** `run` and `write` fire the tool hooks and `ask` sends its `PushNotification`
  first, so headwork's rules see what they would see. A step that goes another way than it says ends the program with
  code 70: a case fails loudly rather than drifting.
- **`run` takes an argv, not a shell line.** `bash` on Windows may resolve to another system's, and no step needs a shell.
- **A dialog is answered in the script or by a line typed into the pane.** `headwork answer` refuses the ask of a session's
  own dialog, so how the scripted user of #904 answers is that item's choice: the line in the pane, or the script.
- **The end-to-end test lives in `crates/headwork`**, since only that package's tests can name the built `headwork`. The
  test program is the fake too, started under the name `claude`, so no test depends on another package's binary being
  built. It has no harness and answers `--list` itself.
- **`eval init` does not install it.** The binary is not a release asset, so the runner (#904) copies its build into
  `<home>/bin`. `launch` does not refuse a home without it: the live tier (#906) wants the real `claude` there.
- **`/exit` typed during a tool call ends the session.** The MCP server climbs the exit ladder before it writes the
  answer to `done`, so a fake that only read the answer made it give up and end the session's process. Nor does the fake
  wait for the server when it leaves.
