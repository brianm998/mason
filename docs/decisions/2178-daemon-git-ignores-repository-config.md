# 2178: the daemon's git ignores the repository's hooks, config commands and ssh command

Decision: an agent can write the shared `.git` (the sandbox leaves it writable on purpose), so the daemon's git must not execute anything found there. Every daemon git call gets hygiene (hooks, fsmonitor and `ext::` off, no system config, a daemon-owned global config), refuses a repository whose local config holds a key that can run code, and gets its ssh command from the registration file (`ssh_command`). We chose to refuse such a repository rather than neutralise each key, because `-c` cannot unset a filter or merge driver whose name it does not know. The daemon does not adopt a `core.sshCommand` it finds in `.git/config`: the owner re-chooses the key.

We do not pass `-c credential.helper=`: it would also reset the helper the https remotes need from the daemon-owned config; a `credential.*` key in the repository is refused instead.

Unverified: https pushes with the new helper on the live Mac, and any repository that legitimately needs a filter (LFS): none is registered today.
