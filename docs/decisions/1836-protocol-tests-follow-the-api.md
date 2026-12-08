# 1836: protocol tests follow the API

Decision: fix the two protocol tests, not the daemon. The daemon behaves as designed (DELETE is
an allowed bridge method; the snapshot is queued on the view pool after the welcome). The tests
now send PUT for the refused call and wait for the snapshot before holding view-pool threads.
