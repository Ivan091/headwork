# The dashboard reopens review findings

Superseded by `2026-12-12-dashboard-removed.md`: the web dashboard was removed.

Date: 2026-12-02. Backlog #292, part 3 (#366).

- **Route.** `POST /api/findings/<id>/reopen` with an optional `{note}`, through the existing write admission, runs
  `review_reopen::reopen` as the user and logs a `dash-write` event of action `reopen-finding` with no items. The op's
  refusals are typed `Refusal`s (409), so the route and the CLI give the same text.
- **Server decides what is offered.** The ticket JSON (`GET /api/items/<id>`, `backlog show --json`, `item_show`) carries
  `reviews[].decided[].reopen` as `{to}` or `{refused}`, from the op's own check (`review_reopen::check`), so the page never
  offers a move the op refuses. A finding the binary has not checked has no `reopen` and the page disables its button.
- **Which findings.** `reviewer-kept`, `user-kept`, `cited-accepted`, `dispute-accepted` and `user-dropped`: the findings
  decided without a fix. `user-dropped` is listed for the history and always refused.
- **Citation** is read from the `review-unsettled` event, which holds it structured; the note is free text and is not parsed.
- **Where.** The board's card with a task, or a finished card, offers `Review findings`. The page has no separate ticket page.
- **Double click.** The page sends one reopen per finding at a time, because a second reopen would move `user-kept` on to
  `user-dropped`.
- **Not done.** The op runs `resolve_finding`, the backlog item and the review move without one wrapping transaction; the
  failure window is small and a retry repairs the in-place route, so it stays as in #364.
