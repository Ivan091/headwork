# 2026-12-09: ticket panel resizes by drag, keeps its state across tabs

The ticket panel has its own drag width (`--ticket-w`, `headwork-ticket-width`, default 520 px), separate from the graph node panel's `--side-w`; the full-width button is removed, so the drag is the only way to set the width; the two-column layout follows the measured width (760 px container query). The user answered these on #534.

Leaving the board hides the ticket instead of closing it and brings it back with `#item=<id>` on return; `Esc` and `✕` still close it for good. The state is kept for tab switches only, not across a page reload (no `sessionStorage`).
