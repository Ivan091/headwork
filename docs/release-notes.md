# Release notes

`headwork release-notes <from-tag> [--to <ref>] [--no-store]` prints the Markdown that `release.yml` puts on a release
(backlog #466). The release itself runs on the user's word: `headwork release` or the `release` tool
(`docs/decisions/2026-12-22-release-on-the-users-word.md`).

Preview before releasing, from a checkout with the tags fetched:

```bash
git fetch --tags origin
headwork release-notes v0.1.190 --to origin/master
```

## Where the lines come from

- The range is `<from-tag>..<to>` (`origin/master` by default), first-parent only. A merge commit
  (`Merge pull request #N from ...`) or a squash commit (`title (#N)`) is one pull request.
- With the store (`~/.headwork/state.db`, read only), a pull request is tied to the done items whose worker, respawn or
  replan tasks merged it. The line is `#<id> <item title> (PR #n)`, grouped under the item's epic, else its backlog section,
  else "Other items".
- Without the store (`--no-store`, and on the release runner, which has none), a branch named `i<id>-...` (or the older `item-<id>-...`) names the
  item (grouped under "Other items") and a branch named `e<epic>-<id>-...`, an epic child, names the item and its epic
  (grouped under `Epic #<epic>`); the id must end at a `-` or the end of the name, so `item-466x` and `e2e-tests` name
  nothing. The pull request's title is the line text. The store knows the epic's title and the item's section, so a
  store preview and a `--no-store` one differ in headings.
- The sections are, in order: Delivered, Migrations (store migrations by number, then the notes under `migrations/` with
  their titles), Breaking or retired (pull requests whose title has `!:`, a `BREAKING CHANGE` in the commit message or the
  words remove and retire), and Pull requests without an item. Empty sections are left out.

## In the workflow

The Windows build leg runs the command with `--no-store` against the dispatched commit and uploads
`release-notes.md`; the publish job gives it to `gh release create --notes-file`. When the file is empty (no previous tag,
or the command failed) the release falls back to `--generate-notes` and the migration notes are appended by
`scripts/release-migration-notes.sh`, as before.

A preview with the store therefore has fuller titles and epics than the published notes.
