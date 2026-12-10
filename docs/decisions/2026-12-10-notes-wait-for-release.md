# Migration notes wait for the release that carries them

2026-12-10, item 568.

**Choice.** A migration note of headwork's own repository is `pending` only once the installed build carries it: the
note's file exists in the tree of the build's commit (`HEADWORK_COMMIT`, `version::commit()`). Until then it is
`unreleased`, outside the tick finding, digest, doctor and dashboard, and `migrate apply` refuses it with exit 5. A dev
build, or a commit no clone resolves, holds nothing back. Every headwork note waits; there is no opt-out field.

**Why the commit tree, not a version in `since`.** Versions (`v<year>.<month>.<n>`) are assigned only when the user runs
`release.yml` by hand, so the author of a note cannot know the version when the note merges; a wrong guess would hide or
show the note wrongly and every note would need editing at release time. The commit tree answers exactly: a release built
from a commit carries every note that commit's tree holds. It costs no new field and no extra process, since the notes are
already read through one `git cat-file --batch`. `since` stays documentation only.

**Considered.** The commit that added the note plus `merge-base --is-ancestor`: two more git calls per note for the same
answer.

**Consequence.** A note that needs no binary change also waits for a release. Accepted: releases are frequent and every
headwork note so far ties to the binary. A `waits = false` field can be added later.
