# 2602: Timeline page in Compose and Android

Status: accepted (#2622)

The geometry is a line-by-line port of `TimelineGeometry.swift` and is held equal to it by the shared goldens in `schemas/golden/timeline`. Where the Swift code and the #2621 record could differ, the code was followed; none was found.

- The hover text is a line above the chart on desktop (hover) and phone (tap) rather than a native tooltip: it is the same on both and testable.
- Clicking a bar opens the task on desktop (Swift: double click); on the phone, long press or double tap does, a single tap shows the text.
- Android has its own page in the `android` module (it depends on core, not on the desktop app module); both read the same core geometry and model state.
- The filter is kept as the hidden states, so a state added later shows.
