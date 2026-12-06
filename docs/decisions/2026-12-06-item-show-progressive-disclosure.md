# Progressive disclosure in the MCP ticket tools

Backlog #41. `item_show` returned every output body, so one call could fill an agent's context.

- The trimming sits in the MCP handler (`ops::outputs::OutputsDigest`, `AddedDigest`), not the store: `ItemView` and
  `backlog show` / the dashboard keep full bodies.
- Size is `body_chars`, characters, because the excerpt is cut by characters (400, never a byte slice).
- `item_output_show {id}` is scoped as `item_show` is: any output of any project, orchestrator and every worker. Outputs
  already show in `item_show` to the same callers, so a narrower scope would only hide what they can list.
- `item_output_list` is unchanged (full bodies): it is the explicit "everything" call.
