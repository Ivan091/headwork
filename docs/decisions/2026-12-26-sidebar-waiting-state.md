# The sidebar's waiting-for-background-work state

- One rule for work that never ends: background work stops counting for the sidebar 2 hours after it started. The Stop
  rule keeps its own limit of 24 hours. A registered job has no limit: its process says when it ends. No list of special
  programs.
- The state is sent with `source` `server`. Without it zj-radar v0.12.0 draws the tab row exactly as a working session.
  The cost is the pane's mark (`❯` instead of `✳`). Going back is one word in `sidebar_source`.
- Ended task lines are dropped by sending `idle` first, because the plugin turns a missing task into an ended line.
