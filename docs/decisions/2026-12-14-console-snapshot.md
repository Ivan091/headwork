# The console runs `snapshot` itself

Date: 2026-12-14. Amends the `snapshot` line of `2026-12-11-console-haiku-forwarder.md`.

## Decision

The console has a read tool `snapshot` with one argument, `all`. It writes `<home>/snapshots/<stamp>.md` and returns the
path, the byte count and the Markdown text. It asks no confirmation. `SendUserFile` joins the console's built-in tools,
and the rule tells the console to send the returned path to the user.

## Why

- The 2026-12-11 decision put `snapshot` among the user's steps only because it removed the console's shell. The command
  itself is read only: no store write, no event, no tick stage.
- It writes one file in the home, in the folder the dashboard already serves, so there is nothing to confirm.
- A user under Remote Control had to type `! headwork snapshot` and could not reach the file from a phone.

## No `out` argument

The console writes only to the default path. A path chosen by a model could land in a repository or overwrite a file;
the user who wants another place types the command.
