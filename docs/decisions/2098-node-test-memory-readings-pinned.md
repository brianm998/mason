# 2098: node test memory readings are pinned

Decision: the nodes.rs fixture pins memory pressure and swap with the existing test-only overrides, instead of changing the node's production refusal rules.

Why: the production readings are right for a real node; only the test's node must not depend on the machine running it. The overrides are read on every call, so they hold from the first job.

Rejected: raising `max_swap_used_gb` or skipping the check in production (weakens a real guard), and retrying in the test (hides the fallback).

Open suspect if the flake returns: `lost_after_polls` (default 6, 50 ms per poll).
