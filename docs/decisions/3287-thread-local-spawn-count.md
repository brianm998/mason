# 3287: thread-local spawn count

Decision: add `spawns_on_this_thread` beside the unchanged `spawns_per_minute`. The view runs git on the calling thread, so the count is complete and immune to other tests.
