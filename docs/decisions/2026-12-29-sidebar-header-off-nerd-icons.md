# 2026-12-29: the sidebar has no header and draws Nerd Font icons

Item #1100. The user chose both after trying them in a running session.

- **`header "false"`.** zj-radar v0.12.0 draws a diamond on the header rule that moves while a tab works, and has no switch
  for the diamond alone, so the title, the tab count and the needs-you count go with it. The density `cards` also drops the
  rule but paints its own panel, which was turned down.
- **`glyphs "nerd"`.** The plain Claude mark is missing from some fonts and then shows as a green emoji box that reads as a
  status. The cost is that the terminal needs a Nerd Font. No config key: the repository has one layout for every system.
- **The font is a `user` step of the migration note,** not `confirm`: the command differs by system and a machine that has
  a Nerd Font skips it.
