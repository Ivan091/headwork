# 2027-01-01: the CLI and the MCP tools are compared from the clap tree

A test walks the clap tree and the tool schemas (`cli_parity`), instead of the hand-written map of write actions, which
only checked that mapped commands exist. It sits in the binary because the clap types do. A hidden command or option is
listed like any other: hiding must not be a way past the test.

A desk `backlog_add` with `after` stores the item, its go and its dependencies in one transaction, the dependencies last:
the planned-go guard takes an item in the backlog only, and stays as it is. `start: analyze` of an item that waits is left
to the analysis runner, which takes it once nothing holds it; where the runner would not (`[dispatch] analysis_runner` off,
or a project headwork does not run) the add is refused, since no store field remembers the request.
