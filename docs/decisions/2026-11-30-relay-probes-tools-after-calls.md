# The relay probes the tool list after each call

Date: 2026-11-30. Backlog #321.

An analyzer gained the `plan_*` tools after `analysis_split` but was never told to list again. The inner server is rebuilt for every request and keeps no state, so only the relay, which lives for the session, can compare listings.

Decision: after each `tools/call` reply is written, the relay sends a private `tools/list`, compares the sorted names with what the client last saw, and sends `notifications/tools/list_changed` when they differ.

- Compared as a name set; descriptions and schemas change only with a build swap, which already notifies.
- An empty, garbled or error probe reply counts as no change, so a transient store failure inside the server's listing never shrinks the baseline. A failing exchange retires the inner server, as on the main path.
- Rejected: exposing the `plan_*` tools to every analyzer from the start (breaks role gating); a flag in the call result (needs the relay to parse results and the server to diff before and after, for one rare call).
- The probe costs one listing per call (a few store lookups); calls are infrequent.
