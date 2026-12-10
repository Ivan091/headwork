# The updater reads four-part release versions before the tags change (2026-12-10)

Epic #592, child #593. Releases are tagged `v<year>.<month>.<n>` today; the epic moves to `v<year>.<MM>.<DD>.<n>`.

- **Four parts.** `Version` in `crates/core/src/update.rs` carries an optional fourth number. Ordering is numeric on
  `(major, minor, patch, build)` with "no fourth number" lowest, so `2026.12.10.1 > 2026.12.5 > 0.1.191`.
- **Zero-padded month and day (the user's choice).** A four-part version prints month and day as two digits
  (`2027.01.09.2`), `n` unpadded; a three-part one prints as before. Parsing accepts both padded and unpadded fields. The
  printed form is the real tag, which names release folders and is compared with GitHub's tag text.
- **Parser first.** Every installed binary parses tags with `Version`; an old one reads `v2026.12.10.1` as nothing and would
  never see it as newer. This change ships in a release that is still three-part, so every machine updates to a binary that
  understands the new shape before the first four-part release exists. `release.yml` is unchanged here.
