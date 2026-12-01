# 1403: the agent's network allowlist is a loopback proxy under sandbox-exec

Decision: `network = "allowlist"` denies the sandboxed agent all network but a CONNECT proxy in masond (and the step contract's socket). The proxy matches host names against the project's list. Off by default.

- `sandbox-exec` rules filter by address class and port, not host name, so names are matched in a proxy.
- Bubblewrap is refused: `--unshare-net` cannot reach a host loopback port without a unix-socket bridge, which is not built. It never runs with the network open instead.
- Fail closed: no proxy, or a sandbox that cannot enforce the list, runs nothing.
- Refusals are a file in the task's directory, written as they happen, not a new event kind in the log: they change no task state, and the reducer and event log stay untouched. The agent cannot write that directory.
- `network_hosts` replaces the default list instead of adding to it, so the file shows everything that is allowed.
- The proxy connects through the test-mode network guard (`netguard::connect`); `netguard.rs` itself is unchanged.
