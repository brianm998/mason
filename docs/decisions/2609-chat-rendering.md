# 2609 — Bound Markdown work in the Swift chat transcript

Keep a FIFO cache in transcript state so lazy rows can disappear and return
without losing their parsed blocks. Hash both message ID and source using
Swift dictionary keys so equality checks also handle collisions. Fonts and
link handling stay in the view. After 256 entries an evicted row can cost
another parse. A separate live slot prevents streaming revisions from
evicting stored messages.

Sample the latest partial at 100 ms intervals. A continuous stream therefore
makes progress without restarting a delay per token. Unchanged samples leave
the displayed value alone. The sampling task ends with the partial view.

Use measured growth to trigger automatic follow. Treat 50 ms of quiet after
a programmatic scroll as layout settling, and absorb offset changes even
afterwards. Growth within that settling interval can wait until the next
growth event. Logical updates still mark unread content when unpinned.
The gate is tested with synthetic measurements. Actual lazy layout timing
and input latency on a busy Mac were not measured.
