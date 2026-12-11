# 2111: ad-hoc sign the app in an unsigned dmg

Decision: when SIGN_APP is empty, macos-dmg.sh ad-hoc signs MASON.app and verifies it. The signed path is unchanged and the e2e verify is not gated on SIGNED.
Why: an unsealed arm64 app fails verification and will not launch; ad hoc is the minimum usable seal.
