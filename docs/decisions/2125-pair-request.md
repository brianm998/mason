# 2125: phone-initiated pairing is a held request and a banner

**Decision.** `POST /pair/request` on the LAN listener is open, and grants nothing. It records a pending request (one per source IP, at most 5, 120 s) and holds the connection. A code exists only after an owner allows it (`POST /pair/requests/<id>/allow`, behind the token guard or on loopback, viewers refused). The code goes down the held connection and nowhere else.

**Why a long poll, not a poll route.** The ticket allowed either. A held connection returns the code to the connection that asked, so there is no id to guess and no second route that hands out codes. The per-IP limit needs the peer address, so `serve()` now passes it to the router as an extension.

**Why a banner, not an EventKind.** Devices are a store table and a pending request is transient. A persisted event kind would need reducer and codec arms for state that lives 120 s. The banner is built in `header()` and a bus poke at each change refreshes every monitor. The request id rides in `Banner.target`; no proto change.

**Risk for review.** Anyone on the LAN can fill the five slots, which blocks phone-initiated pairing (not the code or QR path) for up to 120 s. The name is untrusted: cut to 60 characters, control characters removed, shown as plain text. A spoofed daemon never reaches the owner's desktop, so no banner appears there and the phone times out; the phone still pins to the Bonjour fingerprint as before, so Request pairing is no stronger than the Nearby list.

Not verified: no device run.
