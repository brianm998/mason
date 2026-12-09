# 1962: New Project starter tasks live in the brief

Decision: the starter-task proposal is stored under the session brief's `_tasks` key rather than a
new table, so no store migration is needed and the agent cannot write it (`merge_brief` skips `_`
keys). Keys are the tool's positional `task:N`. Approval files with `TrustSource::Owner` through
the ordinary filing path, as queued and explored; no trust file or PROTECTED path changes. The
proof task is canceled only when at least one starter task was filed. Edits by the owner are
told to the agent with each message, so a later `propose_tasks` can keep them.
