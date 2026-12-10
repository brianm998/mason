# 2015: LLM Providers page: cards in a row with usage on them

Decision: the page is "LLM Providers"; accounts are fixed-width cards in a wrapping row (highest priority first), usage is on the card, and order and policy are explained on the page.

Why: the column of full-width cards hid usage and did not say the order is the preference. Pure functions in MonitorCore (rank label, drag label, usage lines) keep the rules testable without a view. The drag status uses a `DropDelegate` so the dragged card is known at the target.

Not verified: no build or test ran when this was written.
