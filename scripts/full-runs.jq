[.workflow_runs[]
  | select(
      .event == "schedule"
      or (.event == "workflow_dispatch"
        and (.display_title == "full tests" or .display_title == "full tests of " + .head_sha)))]
