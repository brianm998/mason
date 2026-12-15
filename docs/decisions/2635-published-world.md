# 2635: world() reads a published slot

Decision: the writer publishes `Arc<World>` to an `RwLock` after commit; `world()` reads it.
Read-your-write holds because publishing precedes the append reply. Readers get 3 connections.
Rejected: sequence-number waits (nothing needs them).
