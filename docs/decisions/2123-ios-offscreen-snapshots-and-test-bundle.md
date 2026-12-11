# 2123: iOS snapshots via ImageRenderer, and a host-less iOS unit-test bundle

Status: accepted (task 2310).

The iOS-only branches were only compiled. The phone snapshots used NSHostingView, so they could
not run under UIKit. Decision: phone and iPad snapshots both use `ImageRenderer`; a host-less
`MasonIOSTests` bundle (XCTest, no UI tests) runs those branches under UIKit on a simulator.
`make ios-test` is CI-only because the expired Xcode test certificate hangs the Xcode test action on
the coordinator. Host-less keeps it off any app launch and off any screen.
