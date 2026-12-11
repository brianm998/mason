# 2139: iPad split navigation

- Top bar stays above the split view, full width, so it wraps once for every orientation.
- Back and forward stay on the model's history; the detail stack holds no second back stack.
- Portrait gets a sidebar toggle in the detail navigation bar; selection hides the overlay.
- The sidebar column width comes from `MonitorModel.fit`, as on the Mac.
- Not verified: device behaviour of the column visibility, and offscreen rendering of the split view.
