# 3619: the s183 union gate follows the test on develop

Status: accepted (stage s3866, task 3904); owner confirmation pending

## Decision
Exit script s183 (stage 183) checks that when two tasks are red only together, the first lands and the second is sent back naming it. This replaces the script's earlier "neither lands, both are told". The decision in 0178, that a `batch` tier verifies the union before anything is pushed, is unchanged.

## Why
4216e91cdb ("Split a red landing batch into independent sub-batches") changed this behaviour on purpose and rewrote the test to match, but left the script naming the old test.

## Owner action
Confirm first-lands against decision 0178. Going back to "neither lands" would be a change to the landing code, not to this gate.

## Not verified
No test here asserts that the red union is never pushed to `mason/ci/*`.
