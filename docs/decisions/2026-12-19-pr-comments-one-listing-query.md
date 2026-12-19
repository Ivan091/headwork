# 2026-12-19: the first page of every repository is listed in one query

Item 880, after `2026-12-19-pr-comments-listing-watermark.md`. With the watermark most repositories need one page; one
`gh api graphql` spawn per repository (~550 ms each) was still one spawn too many.

- **One aliased query.** `GitHost::pr_activity_first(&[(repo, floor)])` lists the first page of up to 10 repositories of
  a host in one query (`r0: repository(...) { pullRequests(first: 100, ...) }`, as `pr_comments_many` aliases pull
  requests) and answers one `Result<ActivityPage, _>` per repository, in order. The default implementation lists each on
  its own.
- **A failing alias leaves the others intact.** `gh` exits 1 when the errors list is not empty and the failed aliases are
  null: `run_gh_data` returns the answer while it holds `"data":{`, and a null alias is that repository's failure
  (`pr-comments:list:<repo>`), with no watermark set for it.
- **Paging on alone.** A page with more pages whose oldest pull request is still at or after the repository's floor is
  listed again with `pr_activity(repo, floor)` (every page from the first; the one wasted page only costs a repository
  that outgrows a page, which the watermark makes rare). Owner and repository names that are not `[A-Za-z0-9._-]` are
  refused instead of quoted into the query.
