# 3678: a refused SSH key is the owner's to hear about

Task #3924.

- 5 minutes, a constant: long enough to ride out a passing fault, short enough that a reboot does
  not go unnoticed.
- Only SSH refusals. The advice (load or choose a key) does not help an https remote, which keeps
  the `push-auth:` alert after `fetch_alert_after`.
- One alert per project: none while the landing hold or the switch to SSH already asks for a key.
- The Keychain is loaded by the `masond` binary, not `Daemon::start`, so in-process tests never
  touch the owner's agent.
