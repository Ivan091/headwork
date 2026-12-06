# Answering an ask marks the item's result read

Decision (epic grill, slice 3 of backlog #479): a user's answer always marks the result read, with no `[reads]` setting.
It marks only when the answer stored a `decision` output (question and review asks of a task linked to one item), because that
output is what made the item unread with the user's own answer. Tick-settled answers and permission asks mark nothing.
`headwork unread` undoes it.
