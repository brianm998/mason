# 2717: Monitor liveness off the main actor, debounced visibility resubscribe

Decision: record "last heard" in a lock-protected box written by the receive task; debounce
visibility-driven resubscribes by 1 s; keep `subscribe(for:)` free of side effects, with page
fetches in the pages' `.task`. Why: a main-thread stall otherwise dropped the connection as
stalled and every reconnect or flip made the daemon resend all views whole.
Other resubscribe causes stay immediate.
