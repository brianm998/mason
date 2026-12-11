# 2115: `mason lan doctor` reads the daemon's side only

Decision: the doctor checks what the daemon can see (bind, served cert, mDNS read-back, host names, apns, devices) through a `Probe` trait so the check list is testable without a network.
Why: the phone's view cannot be observed from the Mac; each likely cause has a daemon-side signature.
A missing `[apns]` section is a failure, not a skip, as the ticket lists it; skipped means not run (mDNS off, LAN off).
