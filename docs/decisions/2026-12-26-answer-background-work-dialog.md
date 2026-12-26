# 2026-12-26: the exit ladder answers the background work dialog

With a background shell or a monitor alive, `/exit` opens Claude Code's "Background work is running" dialog (seen on
Claude Code 2.1.358 in a Zellij pane, 120 columns). Nobody answered it: a second `/exit` after Escape and Ctrl+U closes
it and opens it again, and only the two Ctrl+C got through, after two graces of 15 s (median about 33 s for ladders
that reached step 3). Enter on the preselected "1. Exit and stop tasks" ends the session in about 0.4 s.

```
  Background work is running
  The following will stop when you exit:
  shell · Sleep 600 seconds in background
  ❯ 1. Exit and stop tasks
    2. Move to background and exit
    3. Stay
  enter to confirm · esc to cancel
```

Choices taken (the user's, backlog #1041):

- While it waits after a step, headwork reads the pane (first after 1 s, then about once a second, so a session that
  leaves at once costs no read) and sends Enter, at most once per session and step, only when the bottom of the screen
  is this dialog with that option selected (a quoted copy above another dialog does not count). It logs `exit-confirmed`. Every other screen, and a screen that cannot be
  read, leaves the ladder as it was. A reworded dialog is as slow as before, never typed into.
- Option 2 is absent when agent view is off, so the recognizer asks neither for it nor for the number of "Stay". No
  setting skips the dialog.
- Every end path, not only a self-close.
- An ignored step logs the pane's last lines, to explain the slow closes that show no background work. They stay in the
  local store, and recaps leave them out.
- The ladder's steps and the grace are unchanged.
