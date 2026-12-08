# 1865: one helper names the owner in the CLI

Every owner-only CLI command must send the owner's identity. Hand-copying the `$USER` default into each arm let `task diagnose` miss it. `act_as_owner()` is the single place; the owner check in the daemon is unchanged (`attention::is_owner`, protected, untouched). Only the 403 text for an empty name changed, to point at `--as`.
