# 2354: hold admission of self-tasks while the nightly is red

Decision: the owner's recommended answers. (a) Owner-filed tasks are held too. (b) A fix is `Priority::Urgent`. (c) One cut-off leaves the previous verdict; two in a row count as red. (d) Filings are kept; only admission is held. The lift is an owner-only expiring row (at most 24 h, reason required), with no config key and no permanent off switch. The decision function lives in `selfguard.rs` (protected) so it cannot be weakened unseen.
Not verified: behaviour with Q1/Q3/P7/P2 (not present); header display.

Amended 2026-12-22 (decision 3467): the hold and the lift are removed. A red full test stops no
task from starting.
