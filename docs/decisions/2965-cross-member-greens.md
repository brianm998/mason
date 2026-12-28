# 2965: a batch skips tests only one member's green proves

Summary: tests in the union pick that a member ran green and no other member reaches are not rerun by the batch.

A member's green on its own tree holds on the union tree for every test that the landing
selection does not pick over the files that differ between the two trees. That one difference holds
the other members' patches, the base drift, resolved conflicts, regenerated files and fix-forward
commits. A selection that runs the suite whole, a shared or unplaced test name and a tested tree
that is gone keep the tests in the pick. Protected path: landing.rs needs the owner's approval.

Amended 2026-12-27 (owner-approved). The names are left out by the same pass as the test groups, so
whole targets are covered, not only filtered lines, and the testing step's `run_check` credits
count. A member whose tree is the batch's tree needs no selection. The first rule judged reach by the
coverage map file by file and reran everything for a file the map had never seen, which most batches
have; the selection replaces it. Known reds, tests a member was filed to
fix and tests red for a member run anyway. The rule is in docs/test-groups.md.

Amended again 2026-12-27 (owner-approved). A new Rust file that nothing old can reach, with the
`mod` line that declares it, and a `Cargo.lock` that only took the workspace's new version, no
longer make this comparison pick old tests. Whatever cannot be told with certainty from the text
keeps the old answer. Only this comparison passes over anything.

Amended 2026-12-27. Testing mostly runs on this Mac, and those runs left no pass at all. A testing
step's run on this Mac now keeps its passes when the worktree held exactly the committed tree from
start to end, under a kind of their own that only landing's member rule reads.
