# 2026-12-15: Zellij's read_screen reads the viewport, cut into rows

`read_screen` on Zellij reads `dump-screen` without `--full` and cuts every printed line into rows of the pane's
`pane_content_columns` cells, with the cursor from `cursor_coordinates_in_pane`. Zellij prints a soft-wrapped line as one
line, and Claude Code fills its rows, so read whole the rule, the input line and the status line came out glued and an
idle pane read as `Absent` or as an old `Draft` (`docs/zellij.md`, "Screen"). The cursor's row is known only in the
viewport, and the dump leaves out trailing blank rows, so a scrollback dump could not place it; the prompt checks need
only the bottom of the screen, so a caller asking for more lines than the viewport holds gets the viewport. Widths come
from `unicode-width`, which Zellij counts with too.
