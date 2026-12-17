<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2825: Landing batch explanation in the Swift monitors

Decision: the formatting lives in `MonitorCore.LandingExplain` (pure, unit-tested) and the views
in their own file `MonitorUI/LandingExplain.swift`, called from the batch page, so the step strip
work (#2660) touching the same page does not conflict.

The daemon's scope and placement sentences are shown as sent; the client only classifies segments
as wait (phase containing wait/queue/pickup) or run. Waiting-reason holders and node job counts
are left out until the proto carries them; `landing-batch-explain` is marked done for swift/ios
for the parts built.
