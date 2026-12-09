# 1958: exit-beside flake, no code change yet

Decision: make no change to the test or to PROTECTED code (`suites.rs`, `sched.rs`, `jobs.rs`)
without a reproduced red that names the place. The 120 s wait is not raised and no sleep or timing
bound is added. No owner approval was needed or sought. Next step: a loop of 30 runs on a loaded
node, keeping `describe_task` of each red (see docs/stages/s2183.md).
