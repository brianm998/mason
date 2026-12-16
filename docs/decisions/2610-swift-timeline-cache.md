# 2610 — Cache timeline geometry within the mounted chart

Keep one layout keyed by the protocol snapshot, span, visible states, local
UTC offset and clock minute. Snapshot equality handles corrections with the
same timestamps and allows shared Swift arrays to compare cheaply. Only a
snapshot change rebuilds the title index. Running durations can lag until
the next minute's refresh.

Zoom and horizontal scrolling change which bars are drawn. Keep the full
row geometry for packing and scroll extent, then filter by intersection
before creating gestures and hover text. A 256-point margin covers the
128-point scroll steps. Resolve the selected task and start time against
the current layout so repacking also moves the popover anchor.

Scroll restoration needs the latest offset when its delayed work runs.
Use the clip view on macOS and a non-observable reference on iOS. Only
rounded height changes need to trigger layout. The offscreen checks do
not establish live input latency or verify physical taps.
