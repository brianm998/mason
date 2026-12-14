# 2372: Cap each train's drafts

Status: accepted.

Builds start by themselves, so unpublished trains collect a draft per build. Each train keeps
at most `[train.drafts] keep` (default 8, 1-50) MASON-made drafts; after a ready build the oldest
beyond that are deleted (draft, then tag) and recorded `discarded` with the reason. The owner
chose 8 and chose that the tag goes too. Published releases, the newest ready build, unfinished
builds and anything MASON did not create are never touched, and build numbers are never reused.
The deletion is best effort: a failure is logged and retried after the next ready build.
Rejected: a timer (a ready build is the only moment the count grows), and a new `DeleteBy`
variant (it would change the plugin protocol for no gain).
