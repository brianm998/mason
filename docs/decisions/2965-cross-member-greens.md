# 2965: a batch skips tests only one member's green proves

Summary: tests in the union pick that a member ran green and no other member reaches are not rerun by the batch.

A member's green on its own tree holds on the union tree when nothing else that differs is read by
the test. What differs is the other members' patches and the base drift since the member's green;
reach is judged by the coverage map, and anything it cannot place (unknown non-doc file, shared test
name, missing map, stale green tree) keeps the test in the pick. Protected path: landing.rs needs the
owner's approval.

Amended 2026-12-27 (owner-approved). The names are left out by the same pass as the test groups, so
whole targets are covered, not only filtered lines, and the testing step's `run_check` credits
count. A member whose tree is the batch's tree needs no map. What the batch's tree holds that is in
no member and not in the base counts against every member. Known reds, tests a member was filed to
fix and tests red for a member run anyway. The rule is in docs/test-groups.md.
