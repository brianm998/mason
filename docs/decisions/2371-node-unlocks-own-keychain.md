# 2371: The node unlocks its own signing keychain

Status: accepted (owner approval needed: node signing code and the exit script).

An unlock made from an SSH/sudo shell holds in that security session, not in the LaunchDaemon's, so the owner's unlock never reached the node's check. The node now unlocks in its own session from `~/.config/mason/signing-keychain.pass` (refused unless a regular file, mode 0600, owned by the node user), then sets no timeout and no lock on sleep. The password stays on the node: not logged, not in status JSON, alerts or the coordinator. It reaches `security` as `-p` on a child the daemon starts with no shell. The sudo advice remains only for a node in a login session. Rejected: a macOS Keychain item or `security` stdin (neither exists for unlock-keychain), and having the coordinator hold the password.
