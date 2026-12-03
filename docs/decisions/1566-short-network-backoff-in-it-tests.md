# 1566: the `it` harness uses a short landing network backoff

Status: accepted

A hook-rejected push is retried by the landing after 10, 30 and 90 s (`network_backoff`), so each
failed landing in the daemon `it` tests cost 130 s and the slowest tests set the floor of the
suite. The harness now sets three 20 ms waits; the retries still happen, only the clock goes. The
production default and every assertion stay. The session `tool_timeout` named in the ticket was
not the cause (the scripted agent ignores it). See docs/stages/s1576.md.
