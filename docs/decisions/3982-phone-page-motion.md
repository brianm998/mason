# 3982. Android phone page transitions

Task #3779.

## Decision

- A deeper stack slides in from the end edge and a shallower one slides out to it, both with a fade and
  the `normal` spec. A different page at the same depth only fades.
- A change is shown at once, with no leaving page, when motion is off or reduced, when the project
  changed with it (the leaving page's data is cleared then), and when a notification link opens a page.
- Each stack keeps its own saved state (scroll positions) until it is popped or replaced.

## Why

No page type loses its data on an ordinary push or Back: the model keeps each view until a newer one of
the same kind arrives. Only a link can replace a task or diagnosis page with another, and a link is
shown at once, so no page needs a fade-only rule of its own.
