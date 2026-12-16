# 2708: express holds automatic updates and the drain waits for batches

Status: awaiting the owner's approval (`update_plan.rs` and `update.rs` are protected).

**Decision.**

1. While a testing pause is open for mason, a planned update is held, not drained, unless it is urgent because it blocks landing (unreadable landing configuration, landing freeze fix).
2. A held update goes after express ends only when no batch is running, then under the normal gap rules.
3. A takeover during express waits for the batches in flight, not a fixed time. `mason update --now` is unchanged.

Why: takeovers abandoned #1590, #1596, #1599, #1602 and #1609 on 2026-12-15 while the queue was on the fast track.

Not verified: behaviour on a live daemon; "forming" batches also hold the update (stricter than the ticket).
