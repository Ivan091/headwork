[.jobs[]
  | select(.conclusion == "cancelled" or .conclusion == "failure")
  | select((.runner_name // "") == "")
  | select((.steps // []) | all(.conclusion == null or .conclusion == "skipped" or .conclusion == "cancelled"))
  | select(((.completed_at | fromdateiso8601) - (.created_at | fromdateiso8601)) >= $min)
  | .name]
