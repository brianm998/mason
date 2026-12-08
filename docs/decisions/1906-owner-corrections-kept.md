# 1906: owner corrections are kept in the store

Retry notes lived in a per-task file removed on landing, and cancels and rejections kept no
reason, so the review's lesson pass saw one day of them at most. Each owner retry note is now an
intervention, cancel and reject take a reason, and the review reads everything since the last
completed review. Grouping stays by exact text, or by a `signature` field where an item has
one; the LLM clustering is left for a later task.
