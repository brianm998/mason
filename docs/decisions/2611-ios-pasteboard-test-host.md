# 2611 — Give UIKit unit tests a simulator app lifecycle

In job 152131144744 the expectation around the global-queue copy expired.
The iOS sink returns true only after setting the system pasteboard. The log
cannot distinguish a delayed queue from a blocked setter. Reading the shared
result after timeout also left a race with a late completion.

Use the same main-actor context as the app and a separate SwiftUI host with
an empty scene. This costs a simulator app launch but avoids Mason startup,
pairing and network work. The host is a dependency of the unit tests only.
A fake sink would miss failures to update the system pasteboard.

A synchronous UIKit call could block an in-process timeout. Enable Xcode's
test execution timeout for the suite with a one-minute default allowance.
This also bounds unrelated tests, so a slow runner can fail a case. Keep
the CI job limit as the outer bound and preserve xcodebuild's exit status.
