<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2530: the pairing request is a doorbell

Status: accepted (owner's design, task #2737)

The phone trusts the TLS fingerprint it got from mDNS, which anyone on the LAN can publish. A fake
daemon could forward the phone's request to the real masond and receive the code on Allow. So the
request grants and returns nothing: Allow answers "scan", and the code and QR show only on the
monitor where the owner clicked. A response that still has a `code` is never used.

Limits: 10 minutes for a denied source, 3 new requests a minute daemon-wide, owner-controlled
mute (24 h at most). `clients/features.toml` gains `pair-request-doorbell` (a protected file; it
waits for the owner's approval).

Unchanged: `POST /pair/codes`, the QR and `mason://pair`, and the LAN open route set (mute is
behind the owner guard).
