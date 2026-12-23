def summary: split(" / ") | last | . == "gate" or . == "full";

[.jobs[]
  | select(.conclusion == "cancelled" or .conclusion == "failure")
  | .name
  | . as $name
  | select((summary | not) or ($stuck | index($name)) != null)] as $ended
| ($ended - ($ended - $stuck)) as $unacquired
| ($ended - $stuck) as $failed
| {
    class: (
      if ($ended | length) == 0 then "none"
      elif ($unacquired | length) == 0 then "real"
      elif ($failed | length) == 0 then "unacquired"
      else "mixed"
      end),
    unacquired: ($unacquired | join(", ")),
    failed: ($failed | join(", "))
  }
