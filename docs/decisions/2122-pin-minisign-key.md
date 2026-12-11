# 2122: pin the owner's minisign key

Decision: pin the key in both release.rs and install.sh, after the owner's approval of #2248.
`trusted_key`, the `MASON_MINISIGN_PUBKEY` override and the refusal paths are unchanged.
The same-key check is an exit script (s2347), not a Rust test reading the shell file.
Unverified: the key against a real signature, and the first three characters, which were
reconstructed from the key id (see docs/stages/s2347.md).
