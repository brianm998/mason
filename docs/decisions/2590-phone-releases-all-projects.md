# 2590: Phone Releases shows all projects read-only

Decision: the Android phone page reuses the shared Releases selectors (`projectViews`, `cards`, `unconfigured`) and draws a plain list, with no setup button; setup stays a desktop action. Tested through a pure helper because the android module has no Compose UI test dependency.
