# 2822 — a base-fix task is judged by its own head

Finding the base red is why the fix task exists, so it is never failed as "red on the base
alone" (#2918). Such a batch is judged on its own head; its freeze clears when it lands. A
host-bound check (Windows) is unreadable elsewhere, so the base reading is unknown. Stored reds
are not reused while a freeze has a fix task. Touches `landing.rs` (protected): owner approval.
