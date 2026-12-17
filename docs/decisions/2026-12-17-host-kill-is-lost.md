# A session killed under claude is lost, not ended (2026-12-17)

On 2026-12-17 the `headwork` Zellij session died and four tasks went `interrupted` with `process-lost`, but were never
auto-resumed: the launcher's `exited` always wrote the session `ended`, and the tick resumes only sessions that are `gone`.

## Decision

- `launch::exited` decides at the source with `ExitVerdict`: exit code 0 or a last `SessionEnd` reason of
  `prompt_input_exit` or `logout` is the user's exit (`ended`); anything else leaves the session `gone`. `clear` and
  `resume` are conversation switches, not exits. A `gone` written here replaces an earlier `ended` from a `SessionEnd`
  with `other`. `lost_not_ended` is unchanged. No schema change.
- A running task in normal mode goes through `lost::mark` (cause `launcher`), so it gets the interrupted recap, its asks
  are superseded and a deleted Zellij session is named. Spawning and parking keep the bare transition.
- When `exited` marks a task lost and another task went `process-lost` within 10 s, a `machine-loss` with cause
  `launchers-lost` is logged unless one logged since the earliest of them exists, so they resume after 60 s, past the
  12 h cap.
- A crash of `claude` itself (non-zero exit, no user reason) is auto-resumed too, under the 12 h cap.
