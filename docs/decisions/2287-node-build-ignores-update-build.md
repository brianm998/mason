# 2287: node build ignores `[update] build`

Decision: of the two options (node always runs plain cargo, or skip the node build when `[update] build` is set) we take the first: the node builds with its own toolchain, and `[update] build` remains the coordinator's local fallback command. Reason: a custom build can name coordinator-only paths; sending it to a node fails with 127.

Consequence: the node's artefacts come from plain cargo even if the local custom build differs (e.g. relays to another host). Not verified on a real node.
