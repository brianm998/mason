# 2607 — Sample an outstanding UI ping on direct macOS builds

A recovered ping measures the delay too late to identify the work that caused
it. Use the watchdog's monotonic clock and last answered visibility to decide
while the ping is outstanding. Reserve an attempt under the lock before
dispatching work, so failures also respect the five-minute cooldown.

Run sample and filesystem work on a separate serial background queue. Name
reports with UTC timestamps for chronological sorting. Publish a successful
file by sample ID so recovery can precede completion without giving a newer
stall the wrong report. Keep the latest logged stall in memory. The Store
app passes its flavour at startup because its compilation flag belongs to the
app target and may not reach the shared Swift package.

The visibility observation can be stale during a freeze. A failed capture
leaves the duration available without a link. Actual sampling permissions
and the contents of a live hang report remain unverified.
