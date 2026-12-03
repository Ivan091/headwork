# 2026-12-03: the output viewer serves plain text and compares the file with the shown body

`GET /api/items/<id>/outputs/<output id>/view` (backlog #405) serves an output's text as `text/plain; charset=utf-8`, not
JSON, so the URL opens in a browser tab of its own on this machine and nothing in it can run; where the text came from and how
its file compares travel in the `X-Headwork-Source` and `X-Headwork-Disk` headers. The ticket panel (P4) already has every
body from `/api/items/<id>`; it fetches `/view` for the one output it opens, to get the disk state and the fallback text.
"Changed on disk" compares the file with this output's own body by `outputs::content_hash`, not with `output_exports.sha256`,
because that record is kept per path and names the newest output written there, which for a replaced output is another row;
so `changed` also shows when a newer output rewrote the file.

A file is read, for the fallback or only to hash it, through one reader whose lexical checks run before any file system call:
no `..`, no UNC or device prefix, and inside a root by `outputs::within_roots`, the rule the exports use, against the roots
`explore::brief_root_dirs` expands for every reader. A stored path outside the notes folders, a UNC share included, is never
touched; a root spelled differently on disk (a `subst` drive, a junction to it) is outside by that rule, as it is for exports.
Only a `NotFound` error reads as missing; any other I/O error is `unreadable` and carries its message. A config that does not
load is named in the refusal of a fallback and shows as disk state `unknown` beside a stored body. Symlinks are refused even
when they point inside a notes folder, a folder named like a note is refused as not a regular file, and links and junctions on
the way are resolved by `canonicalize`. Left open, because the notes folders are the user's own and their writers could paste
any text as a body anyway: hard links, and a writer that swaps a folder on the path for a junction between the
canonicalization and the open (std has no safe query for an open handle's final path, nor a stable file id on Windows, and
`unsafe_code` is forbidden; a re-check after the read was tried and dropped, since a swap back defeats it).

The writer side (`outputs::exportable`, `read_text`) shares the lexical rule but follows symlinks when it stores a file's text
at `item_output_add`; the viewer then serves that stored body. Refusing symlinks there is left to a follow-up in the outputs
code. Every non-file kind is served from its body; only kinds that carry text read from a file (`outputs::carries_text`, so
not `link`) fall back to the disk.

Rendering Markdown and the "re-read" token write stay with the ticket panel (P4), which brings the renderer and offers the
button; the renderer's safety rules from the plan (raw HTML escaped, `http(s)` and relative links only, images through the
`file` route) go with it, and P4's review level should match: noted to the orchestrator.
