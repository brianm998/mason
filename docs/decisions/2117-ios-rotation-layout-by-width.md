# 2117: iOS rotates; layout by idiom and width; navigation in the model

The app now supports portrait and both landscapes on iPhone and all four orientations on iPad.
`RootChoice.choose(idiom:width:)` picks the layout: an iPhone is always the phone layout; an iPad
gets the pad layout from 700 pt of scene width (full screen at any rotation, 2/3 Split View), and
the phone layout below it (1/2 Split View on the 11" in landscape is 590 pt, Slide Over). The size
class is no longer used. The phone's `PhoneNav` is now `MonitorModel.phoneNav`, next to `page`, so
a switch between layouts keeps the page. The default text scale is a function of device and
width (`PlatformFeatures.defaultTextScale`): iPhone 1.0, iPad 0.9 at 1180 pt rising to 1.0 at
1366 pt, floor 0.8; a stored choice wins and the width default is never stored.

Not verified: no simulator or device run; the 700 pt threshold and the 0.8 floor at 820 pt were
checked only by the offscreen top-bar fit test. The pad layout's own handling of narrow widths
is the iPad ticket's.
