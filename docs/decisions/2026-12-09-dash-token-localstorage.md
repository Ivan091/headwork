# The dashboard keeps its write token in localStorage (2026-12-09)

Superseded by `2026-12-12-dashboard-removed.md`: the web dashboard was removed.

Backlog #528.

- Before: `dash/token.js` kept the token in `sessionStorage`, which dies with the tab. Since the orchestrator was removed
  (#340) the tick restarts `headwork dash` without `--open`, so no page is opened with a tokened link; after the wmux
  restart of 2026-12-09 the Backlog tab lost every row action.
- Now: the token goes into `localStorage` (`headwork-token`), taken from the `#t=` fragment as before. A `sessionStorage`
  token is migrated. A 403 on a write removes it and the page turns read only, with a banner across every tab naming
  `headwork dash --open` (`--tailnet <host>` over https). Blocked storage reads as read only and never throws.
- Why: servers the tick starts open no page, so the page itself must remember the token.
- Risk: a browser profile shared with someone else keeps write access until `headwork dash --rotate-token`.
