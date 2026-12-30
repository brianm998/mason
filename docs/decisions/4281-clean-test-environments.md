# 4281 — Isolate test commands by default

A developer's installed agents, model cache, temp directory and running
daemon must not decide which assertions pass. Use a short world under
`/tmp`, private HOME, CODEX_HOME and TMPDIR, and port zero. Read the
assigned port from daemon.json after readiness. Reserving a port and
closing the listener before startup lets another process claim it.

Expose individual toolchain executables through links in the world. Adding
a host directory such as ~/.cargo/bin also exposes unrelated programs.
Keep build caches and SDK locations by name, with the reasons in
`scripts/lib/test-env.txt`. A test can request another program or value
at its call site. In-process tests set paths at the step-host boundary
because changing the process environment races unrelated tests.

The exit guard requires the harness environment before a launch and an
explicit zero port on direct launches. Its reviewed exceptions may only
shrink. Tests of the default or occupied port must remain capable of
exercising that behavior.

## After the root is removed

Several exit scripts remove their root and then run `cargo test`. `cargo` there runs in the
caller's environment, as it did before #4323; the test helpers give each test its own clean one.

Rejected: keeping the clean folders outside the root (nothing would remove them), and editing
each script (the next one written the same way would break again).

The tools linked into the clean PATH are named one by one (`scripts/lib/e2e.sh`). `python3` is
one of them, because the system's is older than the one the scripts need.
