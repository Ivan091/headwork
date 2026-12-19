# 2026-12-04: `backlog show` follows the ticket panel

Backlog #408 (ticket view, P6). The text of `headwork backlog show` takes the panel's rules (`docs/history/dashboard.md`, section 7e).

- **No `none` lines.** An empty section leaves out its heading too; Fields always prints. `backlog output list` prints `no outputs`
  when the item has none. Scripts that grep the text for `Asks` or `Reports` lose those headings; `--json` and `item_show` are
  unchanged and are what agents use.
- **One Activity section** replaces Asks, Reviews, Recaps and Reports. The merge rule (a recap and the first unused report of the
  same task within 600 s) is copied from `entriesOf` in `dash/ticket.js` into one named constant, `MERGE_WINDOW_MS`, whose doc
  comment points back at the script so the two change together. Times are parsed (`update::parse_utc`) before they are compared.
- **Reports** are the current outputs without `decision` and `review_summary`, each with its viewer URL on `[dash] port`. The
  URL works only while `headwork dash` runs; it is printed anyway because the port is fixed by config.
- **`ticket.rs` stays pure.** The port arrives as a `Viewer { port }` argument from the binary's `ctx`.
