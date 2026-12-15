# 2577: basecheck_coordinator waits are exact

Decision: these tests use exact waits, not the 900 s floor. A node loopback test that cannot
succeed in its stated time should fail in that time with its logs, so it frees its world slot.
Alternative rejected: lowering `MASON_TEST_MIN_WAIT_S` globally, which affects every test.
