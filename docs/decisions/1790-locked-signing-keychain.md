# 1790: A locked signing keychain is reported, and keeps signing runs off the node

Status: accepted (stage 1800, task 2020).

macOS locks a keychain at every restart. A node's user never logs in, so the keychain that holds
the Apple Development identity stays locked until an administrator unlocks it, and every
`xcodebuild` run that signs fails within seconds, which a landing batch blames on the tasks.

## What changed

- **Reported, not blocking.** The node's doctor reads the user's keychain search list and each
  keychain's lock state through `security`. A locked one is a failed, non-blocking check with the
  exact unlock command. Builds that do not sign still work, so the node keeps taking those.
- **Placement.** A run that signs is not sent to a node that reports a locked keychain or no valid
  identity; a node that does not report `signing` is taken at its word, as with `xctest`.
- **Alert with a command.** `keychain-locked`, true while the node reports it. Alerts get an
  optional `command` (table column, `/alerts` JSON, banner field 11), empty by default, so the
  monitor can show it in a selectable block with Copy. The command is never spoken.
- **Command source.** The coordinator builds the line from the node's reported `user` and the
  keychain path, so it runs as given on the node. It never invents an ssh login.
- The alert kind is `keychain-locked` with the header place; the key suffix is the same.

## Not done

- The Compose client does not show the command; it needs a `clients/features.toml` entry
  (protected) and was left for the owner.
