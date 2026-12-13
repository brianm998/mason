# 2381: the Releases view carries every project

Status: accepted.

Supersedes the "a view for every project at once" item in 1857.

`ReleasesView` gains `repeated ReleasesView projects = 6`. When a subscription names no project
(or several), the view's own single-project fields stay empty and `projects` holds one entry per
registered project in registration order, narrowed by `Subscribe.projects`. Each entry is exactly
what that project alone gets: configured, SETTING_UP, or NONE. A subscription naming exactly one
project gets the old shape and an empty `projects`, so older clients still work, and clients built
before the field ignore it. Field 5 was taken (`downloads`), hence 6.

Rejected: one view subscription per project (a client with many projects would hold many).
