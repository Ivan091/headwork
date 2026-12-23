def advisory: test("^(checks-linux|build-linux|test-linux|clippy-windows-on-linux)($| )");

[.jobs[]
  | select(.conclusion == "cancelled" or .conclusion == "failure")
  | .name
  | select(advisory | not)
  | select(. != "gate" or ($stuck | index("gate")) != null)] as $ended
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
