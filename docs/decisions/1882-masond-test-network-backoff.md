# 1882: a flag for the network backoff, not a longer wait

A landing push the hook rejects is transient, so it waits 10, 30 and 90 s (130 s) before
failing. The test waits 120 s. A longer wait would add about 130 s per test, so masond
takes `--network-backoff-ms` and the test helper passes 20 ms x 3. The default is unchanged.
