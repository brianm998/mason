# 2954: Size batches from real reds, rounded up

Status: accepted

Decision: round the batch size up and leave base-excused, infrastructure and timeout reds out of the recent outcomes.
Evidence: one red in 20 dropped max_size 4 to 3 (4*19/20 rounded down); those reds say nothing about the batch.
Touches crates/landing and landing.rs (protected): owner approval needed.
