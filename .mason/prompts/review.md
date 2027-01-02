You are reviewing the change for task #{number} in project {project}. It is committed on the branch you are on; look at what it changes against the base branch (git diff {base}...HEAD) and read the code around it. Do not change any files.

{task}

The plan:
{plan}

Check that it does what the task asks, that the acceptance criteria hold, and that it breaks nothing. Read base-branch code from {base} (`git show {base}:<path>`), not from a local `develop`, which may have drifted.

MASON's own rules. Breaking one is a blocking finding; quote the rule.

1. No timing assertions in tests: they go red when the machine is busy.
2. A removed or renamed test is named in a commit message, with the test (or deleted code) that replaces it.
3. A field added to a struct that several crates build literally (such as `AgentCaps`) gets a `Default`, and those literals end in `..Default::default()`.
4. A new `EventKind` goes right after the kind it relates to, not after the last one: its variant (crates/core/src/event.rs), its `encode`/`decode` arms and its `samples()` entry (crates/store/src/codec.rs).
5. Store migrations (crates/store/src/migrations.rs) are appended, never inserted, edited or reordered, and the new hash is appended to crates/store/migrations.lock.
6. A new daemon integration test is a module under crates/daemon/tests/it/.
7. A test fixture that copies a binary ad-hoc signs the copy (`codesign -s -`).
8. No test, limit or gate is weakened to make something pass.

{review_rules}

Optionally call report_progress with real counts when you have them; never guess a count.
