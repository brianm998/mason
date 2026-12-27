# 3492: Motion is off unless an app turns it on

Task #3760.

## Decision

The Swift clients take their animations from one `Motion` value in the environment. Its default
is off (every animation nil). Only the apps' window roots apply `.motionEnabled()`, which also
honours Reduce Motion. `RootView` and `PhoneRootView` do not.

## Why

Animated state does not always advance in the unattended test windows (decision 1842), and tests
host those two views directly. With the default off they see the end value at once.

## Consequences

- A new window scene must apply `.motionEnabled()`, or its changes happen at once.
- Views animate with `motion.run(...)` or `.animation(motion.normal, ...)`, not a curve of their
  own. The animations that existed before (the provider drag, the task graph) are unchanged.
