# 2026-12-04: the phone reaches the dashboard through `tailscale serve`, admitted by Tailscale's login header

Backlog #432 (epic #223, grill decision 2): the dashboard also answers on the Tailscale address, token as now, so every
action works from the phone. Choices the grill left open:

- **`tailscale serve`, not a second bind.** The server keeps binding `127.0.0.1` only and `serve` forwards to it. A bind on
  the PC's `100.x` address would serve plain HTTP to every tailnet device with no identity, need the address found or
  configured, and drop the loopback-only guarantee the rebinding defence rests on. `serve` gives HTTPS with Tailscale's
  certificate (a secure context on the phone) and the user's login on every request.
- **No config key.** The brief allowed one key only if unavoidable, and `[dash]` was retired on 2026-12-03. The server
  accepts any `<machine>.<tailnet>.ts.net` name, but only with a non-empty `Tailscale-User-Login`. `ts.net` names are
  issued by Tailscale and resolve only inside a tailnet, so a hostile page cannot rebind one to the PC, and only
  `tailscale serve` sets the login (it strips a client's copy; Funnel traffic and tagged devices get none). Listing the
  exact name in a key would add little and would be one more machine-only key.
- **Origin pinned to the name the request came through.** A tailnet request writes only with `Origin: https://<name>`,
  and a loopback request only with a loopback origin, so neither page can write through the other's address.
- **A rewritten `Host` is accepted.** If `serve` forwards with `Host: 127.0.0.1:<port>`, the login plus a tailnet
  `X-Forwarded-Host` count as the tailnet name: a loopback `Host` can only come from a process on the PC, which was
  already trusted.
- **The token stays per run.** `headwork dash --tailnet <name>` prints the phone's address with the running server's
  saved token, to open once per server run. A stable token (open question 3 of the #308 note) is not taken here.
- **Reads stay tokenless.** Any device of the user's tailnet can read the board through `serve`, as any local process can
  on loopback; the docs and the migration note point at tailnet access rules to narrow it.
