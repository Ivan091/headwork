# 2026-12-04: the phone reaches the dashboard through `tailscale serve`, admitted by Tailscale's login header

Superseded by `2026-12-12-dashboard-removed.md`: the web dashboard was removed.

Superseded in part by `2026-12-04-dashboard-token-persists.md`: the token is kept across server runs, so "the token stays
per run" below no longer holds.

Backlog #432 (epic #223, grill decision 2): the dashboard also answers on the Tailscale address, token as now, so every
action works from the phone. Choices the grill left open:

- **`tailscale serve`, not a second bind.** The server keeps binding `127.0.0.1` only and `serve` forwards to it. A bind on
  the PC's `100.x` address would serve plain HTTP to every tailnet device with no identity, need the address found or
  configured, and drop the loopback-only guarantee the rebinding defence rests on. `serve` gives HTTPS with Tailscale's
  certificate (a secure context on the phone) and the user's login on every request.
- **No config key.** The brief allowed one key only if unavoidable, and `[dash]` was retired on 2026-12-03. The server
  accepts any `<machine>.<tailnet>.ts.net` name, but only with a non-empty `Tailscale-User-Login`. `ts.net` names are
  issued by Tailscale, so a hostile page cannot rebind one to the PC's loopback, and only `tailscale serve` sets the login (it strips a client's copy; Funnel traffic and tagged devices get none). Listing the
  exact name in a key would add little and would be one more machine-only key.
- **Origin pinned to the name the request came through.** A tailnet request writes only with `Origin: https://<name>`,
  and a loopback request only with a loopback origin, so neither page can write through the other's address.
- **One admission rule.** `serve` forwards the `Host` the browser sent, so only a tailnet `Host` with the login counts.
  A first draft also took a loopback `Host` with `X-Forwarded-Host`, in case `serve` rewrote `Host`; nothing shows it
  does, so the review dropped it. If a Tailscale version ever rewrites `Host`, the phone gets 403, never more access.
- **The token stays per run.** `headwork dash --tailnet <name>` prints the phone's address with the running server's
  saved token, once the server accepts it, to open once per server run; a stale phone token gets a 403 that names that
  command. A stable token (open question 3 of the #308 note) is not taken here.
- **Reads stay tokenless.** Any device of the user's tailnet can read the board through `serve`, as any local process can
  on loopback; the docs and the migration note point at tailnet access rules to narrow it.
