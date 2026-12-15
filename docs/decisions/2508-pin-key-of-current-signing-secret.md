# 2508: pin the key of the current signing secret

Decision: the pinned release public key follows the existing `MINISIGN_SECRET_KEY` secret, not the other way round.

Why: the owner can print the public key of the secret at once (`minisign -R`), while replacing the secret would also mean re-signing earlier releases. check-secrets compares key ids, so matching pin and secret turns it green.

Consequence: `scripts/install.sh` and `crates/daemon/src/release.rs` must carry the same key; `scripts/exit/s2733.sh` checks that.
