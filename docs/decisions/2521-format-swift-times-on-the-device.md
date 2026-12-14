<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2521 — Format Swift timestamps on the device

Status: accepted

The Swift monitor and iOS app share date formatting in MonitorCore. Format
epoch timestamps in the device's current zone, with an injectable zone and
clock for tests. Downloads poll timestamps show a UTC suffix at a zero offset
for that instant. Provider reset times include a weekday when the reset date
differs from today's local date. With a missing reset epoch, use the daemon's
text verbatim.

The Downloads report also carries date-only labels tied to the daemon's
aggregation. Keep those labels aligned with the report's buckets.
