# 3189: Compose task priority

Decision: the card's key line gets the priority as an extra item in the same fixed-height row, so
`TaskCardLayout.fit` is unchanged. Colours come from existing tokens: Urgent attention, High slow (the warm one),
Low muted. The page menu sends `set_task_priority` and keeps no optimistic value.
