# 2026-12-03: the output viewer serves plain text and compares the file with the shown body

`GET /api/items/<id>/outputs/<output id>/view` (backlog #405) serves an output's text as `text/plain; charset=utf-8`, not
JSON, so the URL opens in a tab of its own (Remote Control included) and nothing in it can run; where the text came from and
how its file compares travel in the `X-Headwork-Source` and `X-Headwork-Disk` headers. "Changed on disk" compares the file
with this output's own body by `outputs::content_hash`, not with `output_exports.sha256`, because that record is kept per path
and names the newest output written there, which for a replaced output is another row.

The file is read, even only to hash it, through the same checks as the disk fallback, so a stored path outside the notes
folders is never touched (`not-served`). Every text kind is served, `pr_summary` included. Symlinks are refused even when they
point inside a notes folder; links and junctions on the way are resolved by `canonicalize`; hard links are not detected.
Rendering Markdown and the "re-read" token write are left to the ticket panel (P4), which has the renderer and offers the
button.
