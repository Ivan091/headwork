# 2026-12-03: the output viewer serves plain text and compares the file with the shown body

`GET /api/items/<id>/outputs/<output id>/view` (backlog #405) serves an output's text as `text/plain; charset=utf-8`, not
JSON, so the URL opens in a browser tab of its own on this machine and nothing in it can run; where the text came from and how
its file compares travel in the `X-Headwork-Source` and `X-Headwork-Disk` headers. The ticket panel (P4) already has every
body from `/api/items/<id>`; it fetches `/view` for the one output it opens, to get the disk state and the fallback text.
"Changed on disk" compares the file with this output's own body by `outputs::content_hash`, not with `output_exports.sha256`,
because that record is kept per path and names the newest output written there, which for a replaced output is another row;
so `changed` also shows when a newer output rewrote the file.

A file is read, for the fallback or only to hash it, through one reader whose lexical root check runs before any file system
call, so a stored path outside the notes folders, a UNC share included, is never touched. Only a `NotFound` error reads as
missing; any other I/O error is `unreadable`. A config that does not load is named in the refusal instead of looking like a
path outside the roots. Symlinks are refused even when they point inside a notes folder, and links and junctions on the way
are resolved by `canonicalize`, checked again after the read. Left open, because the notes folders are the user's own and
their writers could paste any text as a body anyway: hard links, and a writer that swaps a folder on the path for a junction
right after the first canonicalization and back before the second, so the open and the read follow it outside while both
checks match; the second check only narrows that window, and std has no safe query for an open handle's final path.
The writer side (`outputs::exportable`, `read_text`) is still lexical and follows symlinks when
it stores a file's text at `item_output_add`; the viewer then serves that stored body. Aligning the writer is left to the
outputs code, not done here. Every non-file kind is served from its body; only kinds that carry text read from a file
(`outputs::carries_text`, so not `link`) fall back to the disk.

Rendering Markdown and the "re-read" token write stay with the ticket panel (P4), which brings the renderer and offers the
button; the renderer's safety rules from the plan (raw HTML escaped, `http(s)` and relative links only, images through the
`file` route) go with it, and P4's review level should match: noted to the orchestrator.
