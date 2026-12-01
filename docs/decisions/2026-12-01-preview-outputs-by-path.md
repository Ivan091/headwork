# 2026-12-01: Previews and renders are referenced by path

Phase P5 of epic #306 attaches thumbnails, clips, rendered videos and screenshots to the ticket as `preview` and `render`
outputs.

Choices taken here:

- **Reference by path, no copy.** The user decided it: a store-owned folder would duplicate renders of many gigabytes. The row
  keeps the path and, in `meta`, the `size`, `sha256` and `media_type` read when it was added, so the hash still tells which
  bytes were meant after the file moves or changes.
- **A path that goes away is shown as `missing`, never as an error.** Worktrees are cleaned and files move, so the path can
  dangle. `item_show`, `item_output_list`, `backlog show` and the dashboard compute `missing` from the disk when they read;
  the store never does, and the row stays with its history. The file route answers a missing file 404 with
  `{"missing": true}` and the page draws a line instead of an image. Nothing re-resolves or searches for a moved file.
- **Review asks attach their own file.** The preview of a `Review` ask is the file the session last sent with `SendUserFile`
  (the one the digest already shows). The `AskUserQuestion` hook stores it as a `preview` of the single item the task works
  on, and skips the row when the item already holds a current preview of the same hash. The id is quoted by appending
  `(preview: output #<id> on item #<item>)` to the stored question; the dialog the user sees is not rewritten, since a hook
  that edits the user's question would be surprising. The attach is best effort: an error is a `review-preview` note on the
  task and the ask opens as before.
- **Serving.** Only an output the store records for that item, of kind `preview` or `render`, with an image or video
  extension; the media type comes from the extension and `X-Content-Type-Options: nosniff` stays. The file is read whole and
  capped at 256 MiB, so there are no range requests yet; a bigger render is opened from disk.
- **No migration.** The facts live in the `meta` object of the existing table.
