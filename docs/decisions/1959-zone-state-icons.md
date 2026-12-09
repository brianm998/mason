# 1959: zone icons come from a `state` field, not the title

Status: accepted (task 2142).

The icon above a zone heading is chosen by the daemon's `GraphZone.state`, so clients never map a
zone title ("Stopped") to a state themselves. Stopped sends `needs_attention`. The heading row grows
by the small icon's height plus a gap in both clients' geometry, so cards, arcs and the canvas size
follow. An unknown or empty state draws no icon but keeps the row height so headings stay level.
