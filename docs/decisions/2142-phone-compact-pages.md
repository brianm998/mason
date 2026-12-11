# 2142: phone pages are the Mac views with a `compact` flag

Status: accepted (#2314).

Decision: reuse the Mac views and models; each page takes `compact` (default false) and the phone
routes pass true. Compact means one column, fluid card width, secondary sections folded.
Alternative rejected: separate phone views, which would duplicate the models and drift.

Pinch on the phone graph steps the existing card-size preference rather than scaling the canvas
continuously, so layout stays the graph's own geometry.

Not verified: behaviour on a device.
