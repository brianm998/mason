# 3656: a release failure stays on the project card (task 3757)

Approved by the owner on 2026-12-22. Changes the colour rule of decision 2889.

- A project card whose health is `error` is red and one whose health is `warn` is yellow, whether
  or not the project is active. An inactive (idle or paused) card with health `ok` is plain, and
  the control band of every inactive card stays grey.
- A train's failure on the card follows the alert's rule (decision 3491): its newest build that
  ended failed or unconfirmed, until a later build is ready or the owner discards it. A later
  build that is running or cancelled does not hide it, and neither does a run of the failed jobs
  into the same tag.
- A failed build is an error, with its own problem row (key `release:<project>:<build id>`). An
  unconfirmed build is a warning: it names the health line, ahead of the other warnings, and has
  no row. Both open the build's page.
- While a build of the same train runs, the row reads as being fixed, so no diagnosis starts for a
  failure that is already being built again.
- `clear-failed` discards a current `failed-before-upload` or `unconfirmed` build by marking the
  record only. It deletes the draft only for `failed-after-upload`, as before. Discarding also
  lets the release schedule treat the build's changes as new again.
