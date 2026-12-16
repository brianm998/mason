# 2600: a filing inherits the lowest trust in its ancestry

Decision: an agent's filing gets the lowest trust (`Outside < OwnerAgent < Owner`) of its filer task and every task above it through `ProposalRow.filed_by`. When that is `Outside`, the new task is `Outside`, proposed whatever the project's `[proposals]` policy and `blocks_task` say, counted against the outside limits, and recorded with source `outside`. Owner-started filings have no agent ancestry and are unchanged. This is a trust change: it waits for the owner's approval.
