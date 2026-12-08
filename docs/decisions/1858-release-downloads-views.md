# 1858: release downloads in the views

The DOWNLOADS view is built on request from the same `load_report` as `GET /releases/downloads`,
so the two agree by construction (a test compares them). The Releases card and the Release page
take their numbers from `ProjectSnap`, worked out on the accounting refresh thread, so no store
read happens while a view is built (decision of #1690). The refresh runs when a pass of the
snapshot loop wrote rows; its `as_of` is the last poll it saw.

- Windows are UTC calendar periods of the rises seen (day, week from Monday, month); the
  card's `daily_30` has 30 entries, oldest first, ending with the day of `as_of`.
- No train filter on DOWNLOADS: the card gives the per-train numbers.
- A project with no GitHub repo has `downloads` unset on the card and the page, not zeros; the
  DOWNLOADS view then has `has_repo` false.
- Releases that are no train's or version's are listed only when `downloads_other` is set; the
  count left out is `hidden_other`.
- No cache for DOWNLOADS (a later change can key one by a generation the snapshot loop bumps).
