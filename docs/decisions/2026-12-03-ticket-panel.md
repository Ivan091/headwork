# 2026-12-03: the ticket panel takes the Review panel and the findings, and the Markdown renderer is our own

Backlog #406 (ticket view, P4). A card click opens the ticket panel (`docs/history/dashboard.md`, section 7e); the board card keeps its
chips until P5 trims them, but no longer expands or carries a Review panel or a findings list of its own.

- **The analysis block and the findings moved, not copied.** The Review panel's block is the Description tab while an item waits
  for a decision; Start, Later and Unblock moved to the header, Re-analyze stayed with its note and answers in the block, and the
  findings with their reopen buttons are part of each review in Activity. Two copies of the same controls would drift. Retry,
  Re-analyze and Unblock on a blocked card stay, because P5 decides what the card keeps.
- **No vendored Markdown library.** The plan said "the vendored renderer", but none is vendored (`dash/VENDOR.md` lists only the
  graph's files), and a general library would need its own HTML sanitizer. `dash/markdown.js` is about 280 lines that never
  build HTML from text: every node is created with `createElement` and `textContent`, so raw HTML cannot parse whatever the text
  holds. The subset (headings, lists, tables, quotes, fences, code, bold, italics, links, images) is what the notes files use.
  A test (`markdown_script`) feeds it script tags, `javascript:`, `data:`, `file:`, `//host`, a tab inside a scheme, remote and
  unknown images.
- **Images** are drawn only for a source that names the path of one of the item's `preview` or `render` outputs, through that
  output's `file` route. A remote image would make the browser fetch from elsewhere (a tracking pixel in a report), so it shows its
  alt text instead.
- **Re-read is a new output, not an overwrite.** `POST /api/items/<id>/outputs/<output id>/reread` reads the file through the
  viewer's own checks and stores a newer output of the same kind, title and path, which replaces the old one by the store's usual
  rule, so the old text stays in `replaced (n)`. It does nothing when the file holds the stored text. The guard's write-route
  table (`worker-dash-write`) lists it, and a test keeps that table equal to the server's.
- **`ItemView` gained `title` and `added`.** The panel's header and its Created field need them; both were in the store already.
- **Activity omits lifecycle events.** The redesign note lists them, the brief does not, and the ticket JSON carries none; asks,
  reviews, recaps and reports cover what a reader acts on. They can join when `item_view` carries them.
