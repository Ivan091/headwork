# 2026-12-04: the dashboard token is kept in its file across server runs, rotated by command

Backlog #465: the phone link `headwork dash --tailnet <name>` prints went stale whenever the dashboard restarted, since
each server made a fresh token. Choices:

- **The existing token file is the store.** `<home>/dash-token-<port>` already held each server's token for `--open` and
  `--tailnet`; a starting server now takes the token found there and makes one only when none is saved. No store row: the
  store is read by every session and backed up daily (`docs/store-backup.md`), and a secret in it would travel into those
  copies. The file keeps the token out of `GET` answers, events, recaps and the board, and the worker guard
  `worker-dash-write` already refuses any command or Read naming it.
- **The file stays authoritative while a server runs.** The server re-reads it every 2 s: a different valid token is
  adopted, a lost or garbled file is written again with the held one. Rotation is then only a file write
  (`headwork dash --rotate-token`), with no restart, no kill and no second channel into the server. Whoever can write the
  file could already read it, and the store beside it, so following it adds no reach.
- **Rotation prints no token.** It waits until the running server accepts the new token and tells the user to open the page
  again with `--open` or `--tailnet`, so the token appears only where it did before.
- **Windows access stays the profile's.** On Unix the file is 0600. On Windows it inherits `~/.headwork`'s access list
  (the user, SYSTEM, administrators), the same reach as `state.db`. Narrowing it
  further would need `icacls` or Win32 calls (the code forbids `unsafe`) and would not keep out an administrator, who can
  read any file anyway.
- **`--keep-token` is accepted and ignored**, because a running server from an older build passes it to the replacement it
  starts after an update.
- **No migration note.** The first start after the update takes the token the old server saved, so no machine step is
  needed; the Tailscale note's last step now says the address stays valid until a rotation.
