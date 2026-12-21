# 3188: phone priority row is a bottom sheet from the daemon's value

The Priority row opens a confirmation dialog (a bottom sheet on iPhone) and keeps no optimistic value: it reads `TaskRow.priority` only, so a refused change leaves the old level and the daemon's message shows. Card marks reuse existing theme tokens; no new colour.
