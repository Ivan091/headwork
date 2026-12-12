# 2026-12-12: the cursor tells a prompt suggestion from a draft, and busy phrases count only near the prompt

Claude Code shows a dim suggestion after the `>` of an idle prompt (`>` U+00A0 `close the task`). The screen text cannot tell it from a draft, but the cursor can: it stands right after the marker. `idle_prompt` therefore counts the last input line as idle when its rest is blank or when the cursor is on that line right after the marker; a cursor elsewhere (the end of a draft) or none keeps the old rule. The user chose this over turning suggestions off (#648).

The busy phrases were matched anywhere in 60 lines, so an agent's own old text ("Do you want to merge it?") blocked typing. They now count from four lines above the last input line to the bottom, which covers the spinner line, the box border and the footer. A dialog has no empty input line and stays not idle.

wmux answers `read-screen` with JSON; the adapter returns its `text` and maps `cursorY` (a terminal row; the text holds the last `n` rows) to line `cursorY - (rows - n)` of the text, giving no cursor when that falls outside it.

Known edge: a real draft whose cursor sits right after the marker (the user pressed Home) reads as a suggestion, and the comment line is typed in front of it. It is accepted: the user chose the cursor rule, and the screen text has no other signal (an empty prompt and a typed draft both follow the marker with U+00A0).
