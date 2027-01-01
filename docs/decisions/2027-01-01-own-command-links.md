# 2027-01-01: headwork's own commands write OSC 8 links

A line that hands the user a file (`headwork::link`) is an OSC 8 link on a terminal, and when `FORCE_HYPERLINK` is set to
anything but `0` or `false`, so that a `!` command in Claude Code, whose output is captured, links too. Otherwise it is the
plain path. The MCP `snapshot` tool names the file as `<file:///...>`, and `--json` never carries escape codes.

Agents' shells inherit `FORCE_HYPERLINK=1` too, so listings that agents read (`backlog show`, `backlog output list`) stay
plain (backlog #1151).
