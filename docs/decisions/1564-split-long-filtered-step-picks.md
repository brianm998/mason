# 1564: split a long filtered test-step pick across runners

Status: accepted (suites.rs is a trust file; owner approval needed).

A filtered pick ran on one runner however long it was (29.5 min average against 14.4 split eight
ways). The test step now uses the same long-run rule run_check has (#1278). The change decides only
how many runners a pick is split over, not what passes.
