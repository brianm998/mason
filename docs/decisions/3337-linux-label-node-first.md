# 3337 — A node with room may take a Linux-labelled suite

A suite whose runner label is not macOS used to go to GitHub before any node
was asked. Now an eligible node with room is tried first. A suite that names
its own runner needs a node reporting that OS; a label that is only the
project default counts as `any` and a macOS node may take it. Windows labels
still need a Windows node. When no node is eligible the result is the old
GitHub one, so nothing gets slower. Each node reports one OS; multi-OS nodes
were left out because they need the status format to change.

Not verified: which default-labelled suites truly need Linux, and whether the
owner accepts macOS runs of them.
