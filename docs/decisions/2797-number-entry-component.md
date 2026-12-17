# 2797: one number-entry component per client for every daemon number

Decision: every numeric control that sends a value to masond uses `NumberEntry` (Swift and Compose): minus and plus stay, the number is clickable and becomes a text field; the parse and range hint are the pure `NumberEntryRule` in MonitorCore and compose core. Typed values are sent as absolute numbers, not step-aligned. Node limits move from a menu to a popover. iOS text size (a local preference) is left alone.

- Owner request, task #3031. Not verified: the hover cursor and select-all on a real display.
- The Android phone session stepper is not converted (its module has no access to the shared component); features.toml marks android "todo".
