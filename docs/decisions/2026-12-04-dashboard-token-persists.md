# 2026-12-04: the dashboard token is kept in its file across server runs, rotated by command

Superseded by `2026-12-12-dashboard-removed.md`: the web dashboard was removed.

Backlog #465: the phone link `headwork dash --tailnet <name>` prints went stale whenever the dashboard restarted, since
each server made a fresh token. This supersedes "the token stays per run" in `2026-12-04-dashboard-over-tailscale.md` and
the per-run token and `--keep-token` hand-over in `2026-11-29-dash-write-api.md`. Choices:

- **The existing token file is the store.** `<home>/dash-token-<port>` already held each server's token for `--open` and
  `--tailnet`; a starting server now takes the token found there and makes one only when none is saved. No store row: the
  store is read by every session and backed up daily (`docs/store-backup.md`), and a secret in it would travel into those
  copies. The file keeps the token out of `GET` answers, events, recaps and the board.
- **The file stays authoritative while a server runs.** The server follows it once it has bound the port and then every
  2 s: a different valid token is adopted, a missing or garbled file is written again with the held one, and a file that
  exists but cannot be read is left alone. Following it right after the bind closes the race where a rotation lands while
  a server starts (it read the file before a takeover's bind wait of up to 30 s). Leaving read errors alone means a
  scanner briefly holding a just-rotated file never gets the old token written back. A failed save keeps the old file,
  since it is now the only copy of the kept token, and a start that finds the file present but unreadable fails rather than
  serve a token no page holds. Each adoption, restore, first failure and recovery is one line, without the token, in
  `<home>/dash-<port>.log`: a server headwork starts (`ensure`, an update's restart) runs detached with its standard
  error on null, so a console line would reach nobody.
- **Why a watcher and not something smaller.** Two smaller designs fail: restarting the server on rotation needs a
  channel to stop a detached server that headwork does not have (stopping processes is `reap`'s, by rule); re-reading the
  file only when a write's token does not match never fires for a page that still holds the old token, since that token
  matches the server's stale copy, so the rotation would not revoke anything. Reading the file on every admission would
  work, but it puts a file read and its error handling inside every write's admission, and a read error there must fail
  closed (refuse writes) or open; the watcher keeps admission a pure compare against the held token, and its 2 s delay is
  what `--rotate-token` waits out (up to 8 s) before it reports success.
- **Rotation prints no token.** It waits until the running server accepts the new token and tells the user to open the page
  again with `--open` or `--tailnet`, so the token appears only where it did before.
- **No expiry, by choice.** The token stays valid until `--rotate-token`, and `headwork dash` prints the full address on
  every start, so terminal scrollback and an old link stay usable. That is the point of #465 (a phone link that survives
  restarts), and the reach is the user's own devices: loopback, and the tailnet behind the Tailscale login check. An
  expiry would bring back the stale link at a time nobody chose. The docs tell the user to rotate after a leak (a screenshot,
  a shared phone, a device leaving the tailnet).
- **Workers are kept off every `headwork dash` over the user's home, not only the file.** The `worker-dash-write` guard
  already refused a command or Read naming the file. A first cut refused the token flags and the default port only; the
  review showed why that is the wrong key: any server a worker starts over the real home is writable over the real store
  and prints its token, on any port, and a user's dashboard need not be on 8740. So the rule now keys on the home: in Bash
  and PowerShell it refuses every `headwork dash` but `--help`, unless the same command line sets `HEADWORK_HOME` to a
  folder that does not end in `.headwork` and does not name `HEADWORK_HOME` again, which gives a preview its own token and
  store. `cargo run`/`cargo r` with no package named count as headwork too. Gaps, in the guard's docs: the rule is shadow
  unless enforced, a home reached by another path (a symlink, a variable holding the real path), an assignment elsewhere on
  the line, and launchers the shell reader does not unwrap. Whoever can write the file could already read it and the store
  beside it, so following it adds no reach beyond those gaps.
- **Windows access stays the profile's.** On Unix the file is 0600. On Windows it inherits `~/.headwork`'s access list
  (the user, SYSTEM, administrators), the same reach as `state.db`. Narrowing it further would need `icacls` or Win32 calls
  (the code forbids `unsafe`) and would not keep out an administrator, who can read any file anyway. A `HEADWORK_HOME`
  outside the profile inherits that folder's list; choosing such a folder is the user's.
- **`--keep-token` is accepted and ignored**, because a running server from an older build passes it to the replacement it
  starts after an update; a test pins that those arguments still parse. It can go once no machine runs a build from before
  #465.
- **No migration note.** `docs/migrations.md` asks for a `user` step for a new or changed secret when the user has to do
  something; here nothing is needed: the first start after the update takes the token the old server saved, and the
  user's existing link keeps working. The Tailscale note (`2026-12-04-dashboard-over-tailscale`, merged the same day) got
  one sentence changed in its last step, "repeat after a restart" becoming "valid until a rotation". A machine that
  already applied it loses nothing by missing the new wording: the step it ran is still right, only no longer needed
  again.
