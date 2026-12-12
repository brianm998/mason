# 2181: pairing binds both certificates; mDNS never replaces a known fingerprint

Decision: node pairing uses SPAKE2 with the two certificate fingerprints as identities, followed by HMAC confirmations over both, instead of sending the code. A bare HMAC keyed by the code was rejected: an 8-digit code falls to an offline search within the 120 s TTL. The code is spent by the first `start`, so a session has one guess. `/node-pair` is retired (410) and `NODE_PROTO` is 2; existing pairings keep working because fingerprints are pinned on both sides, and the fleet update route is unversioned. A stored node fingerprint changes only through `--host/--fp`.

Cost: a wrong code or an abandoned `start` voids the code, so the owner asks for a new one; anyone who can reach the node listener can void a waiting code (the per-source counting in the follow-up S1 addresses abuse).

Open question for a follow-up: LAN phone pairing (`lan.rs` `/pair`, `pair_request.rs`) was not changed. The `mason://pair` URL carries the fingerprint, so a scanned code is pinned, but a phone that pairs through `/pair/request` after finding the daemon over mDNS may have the same relay weakness. I did not trace the iOS and Android clients.

Unverified: the code was not compiled or run here; `Cargo.lock` needs the first build to add `spake2` and its dependencies. `deny.toml` is unchanged on the assumption that the licences are allowed.
