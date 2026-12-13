# 2406: The minisign pin must match the signing secret

Context: release upload fails because the secret signs with key id 9BC00F598212D63B while the pinned
public key has id 8572DCE4933BE4DE.

Decision: check-minisign-key.sh --sign compares the two ids, read from the probe signature (the key
file's own id is encrypted). It prints ids only. Placeholder or missing pins skip the comparison.

Owner steps: provide the real public key for the secret (or the secret for the pin), and update
PINNED_PUBKEY in scripts/install.sh and crates/daemon/src/release.rs together.
