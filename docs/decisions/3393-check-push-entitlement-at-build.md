# 3393: the push entitlement is checked at build time

Decision: `make ios`, `make ios-release` and the TestFlight workflow fail when the iOS app lacks
its push entitlement. Reason: XcodeGen ignored a misplaced `configs:` block without a word, and
nothing else in the build failed, so TestFlight builds shipped without push. The key file check
in `mason lan doctor` uses the sender's `read_key`, so the two cannot disagree. Protected file:
`.github/workflows/ios-testflight.yml` gains a check that can only fail the run.
