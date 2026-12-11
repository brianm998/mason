# 2150: Owner-action items are cards; every copy button is one component

Status: accepted.

Items were loose prose rows and the page repeated the body with tick commands. Each item is now a
card whose blocks come from the daemon's typed `blocks`; code lives in `CodeBox` with a copy icon, shared
by the chat and the Instructions dialog. Decisions are made in MonitorCore so Compose can mirror them.
Alternative: markdown rendering of `how`; rejected because the blocks are already typed.
Inline-code text is laid out with a wrapping layout, giving up task links inside those lines.
