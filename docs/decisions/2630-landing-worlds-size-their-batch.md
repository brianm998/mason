# 2630: landing test worlds size `max_size` to the tasks the test files

Decision: a batch of exactly `max_size` forms at once, so worlds not about batching set `max_size`
to their task count instead of shortening the window or changing `landing_window_always`. The
production rule in `form_batch` is unchanged. The sizes are pinned by `landing_world_sizes`, which
counts `.task(` filings in the test source. The five-task test keeps its size and takes a 5 s window.
