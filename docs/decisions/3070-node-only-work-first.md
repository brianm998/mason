# 3070: node slots go first to work with no other host

Decision: the shared rank gets one more key, ahead of the start, that puts work with no other host
before work that could run on GitHub. Not a special case in one queue, so every ranked queue
agrees.

Why: scratchpad (no GitHub) waited behind mason work that GitHub could have taken, and the owner
saw the wrong reason for the wait.

Also: a full node counts as taking work, because the node itself reports `accepting = false`
when all slots are in use.

Trade-off: node-only work also goes ahead of GitHub-capable work in this Mac's own queues. A
project with no GitHub setup is rare and its work is waiting on a node anyway.
