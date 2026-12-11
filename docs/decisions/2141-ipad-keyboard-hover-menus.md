# 2141: iPad keyboard, hover and context menus

- Shortcuts are hidden zero-size buttons with `keyboardShortcut`, not `onKeyPress`, so iPadOS lists
  them in the ⌘-hold overlay. Esc uses `onKeyPress` only where no sheet cancel action covers it.
- The task context menu also appears on the Mac as a right-click menu: one code path, and the
  Mac gains Copy id/link.
- Release read-only state derives from `PlatformFeatures.releaseActions`; an explicit `readOnly:`
  still overrides, so the phone and existing tests are unchanged.
- Hover popovers on iOS use `onHover` with a 0.6 s rest; touch keeps the long-press menu.
