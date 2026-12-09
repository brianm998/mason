# 1944: Task graph bands by priority, landed tasks out

Decision: the task graph drops landed tasks and sends only their count (`landed_count`) for the
Landed link; lanes are grouped in bands by priority (Urgent, High, Normal, Low). A task and its
blocker may sit in different bands; that edge is drawn straight, never as an arc.

Why: the owner could not tell urgent from low-priority work by position, and landed tasks crowded
the graph. A landed blocker no longer holds anyone back, so its edge is dropped.

Not verified: client rendering.
