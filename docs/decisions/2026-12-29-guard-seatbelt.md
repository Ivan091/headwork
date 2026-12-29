# The guard is a seatbelt: reserved commands, timeouts and routes

Backlog #1082, from the weak spots of #1074. The user decided on 2026-12-29 that the guard stops honest mistakes and is not a
wall, and accepted each choice below as recommended. `docs/headwork-guard-rules.md` holds the rules as they are now.

1. **Reserved commands get a stricter reading of their own** (`guard/reserved.rs`); every other rule reads a line as before.
   Rejected: a better shared reader for all rules, which may refuse ordinary work.
2. **Only command positions count.** Rejected: any mention, which refuses searches and commit messages.
3. **Four more everyday forms are read:** a variable set on the same line, `cargo run -- <verb>`, a script started from its own
   folder, and `headwork gate run <gate> -- <command>`. Rejected: `eval` and `xargs`, which nobody types here.
4. **Free forms:** read-only verbs in the config key `user_only_except`; `--help`, `-h` and `--dry-run` in code. Rejected: verbs built
   into headwork (a public tool would know a private one's commands), and reserving each writing verb by name (a new verb
   would be open until listed).
5. **`gh release create`, `upload`, `edit`, `delete` and `delete-asset`** are refused in headwork's own repository, for every role.
6. **A guard timeout refuses every call the guard checks, in every session.** It happened twice in 30 days, so it costs about a
   retry a fortnight. Errors and panics still let the call through: they last, and would lock every session out.
7. **`job_start`, `job_register` and `helper_tab` check their command**; a heavy build as a job passes.
8. **A worker's PowerShell call is refused** with a hint to use Bash; the tool stays in the tool list.

Taken while building:

- **An option's value is a guess.** `pubtool --db publish upload` could be read either way; every reading that reaches the
  pattern counts, for exceptions too, so `pubtool publish --project list upload x` passes as `list`. A mistake does not look
  like that.
- **A value of a variable counts whole and split at its blanks**, since the reader does not keep whether `$P` was quoted.
- **A lint also finds an exception as wide as its pattern**, which would free the whole command.
- **`helper_tab` checks the program it starts**, with the `--plugin-dir` it adds itself; `claude --resume` in a helper tab now
  needs the flag, as in Bash.
- **An exception frees only the patterns it narrows**, so a longer `user_only` pattern (`pubtool publish sync --release`) can
  still reserve a form of a free verb (`pubtool publish sync`).
- **A question already allowed goes on at the deadline.** The hook stores an ask and shows the blocked state after its answer
  is known. When only that is late, refusing would leave an open ask whose question the user never saw, so the call passes
  and the journal records it as `slow`. A guard with no answer yet still refuses.
- **The migration note checks the config, not the build**: the build that carries the note always knows the key, so a check
  of the build would settle the note before anyone read it.
- **The old `docs/guard-rules.md` is deleted**; it was a stale copy of a part of `docs/headwork-guard-rules.md`.
