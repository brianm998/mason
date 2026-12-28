# 4074: the group that lands alone holds at most 8 tasks

Date: 2026-12-27. Task #4327.

Normal batches hold at most `max_size` tasks, but the group of tasks that qualify to land with
only the cheap checks had no limit: batch #2471 had 35 members, and one task's lint error held up
and sent back 31 of them.

`solo_max_size` in the landing definition limits that group. The default is 8 and 0 means no
limit. It is its own key, not `max_size`, because such a group costs one lint and one build
whatever its size, so it can be larger than a batch that runs the suites. The front of the queue
goes first; the rest form the next group.
