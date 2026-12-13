# 2300: iOS builds on Xcode 26 (macos-26); CI builds Release

The v0.1.0-5 TestFlight archive crashed swift-frontend (Xcode 16.4, macos-15) in SILGen
(`AppRoot.body`, `StoredPropertiesRequest(PadRootView)`) in the Release build. ios.yml only built Debug.

Decision: both workflows run on `macos-26` and the shared `.github/actions/ios-setup` selects the
newest `/Applications/Xcode_26*.app`; ios.yml gains `make ios-release` (unsigned Release, generic iOS).
No source restructuring of PadRootView was done.

Not verified: that Xcode 26 fixes the crash, that macos-26 has the iOS 18/iPhone 16 simulator the
test target names, and the exact Xcode 26 minor on the image. Those show in the ios.yml run.
