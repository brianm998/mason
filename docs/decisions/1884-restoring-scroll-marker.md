# 1884: the scroll restore marker sits under a spacer

Decision: the marker `RestoringScroll` scrolls to is the second child of a VStack in the content's
overlay, below a clear spacer `target` tall, so its own top is `target` down the page. Applying
`.padding` before `.id` (the old form) puts the identified view at the top. Unsettled pages whose
content is shorter than the target retry when the content grows. Other scroll views (landing,
releases, editor, phone, Compose) are left for a follow-up; see docs/stages/s2109.md.
