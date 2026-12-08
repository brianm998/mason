# 1738: List every open issue

Decision for task #1745. One page of 100 issues sorted by update left older open issues unread.

- Open issues are read page by page in creation order (stable while issues are edited), so an edit
  does not move an issue to a page already read.
- Closed issues come only with `since=<last listing>`, so closures still cancel tasks. A closure
  changes an open page, so it always breaks an all-304 answer.
- The poller's one ETag string carries one ETag per page and the listing time; the poller code is
  unchanged. The adapter keeps the last pages' items to answer 304 pages.
- Cap: 30 pages (3000 open issues). Past it an attention item names the project and the cap.
- Alternatives dropped: a new `Listing` field for the cap (breaks every literal); `sort=updated`
  (pages shift while reading).
