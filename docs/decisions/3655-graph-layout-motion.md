# 3655: when the task graph moves

Task #3762.

- Only a change of layout animates: node places, edges, zones, bands and groups. Text and progress
  do not, and neither does a change of card size, text zoom or orientation.
- The first view, another project and the first view after a reconnect are placed at once, card
  colours too.
- More than `Motion.moveLimit` (150) moved cards are placed at once.
- A card that comes from outside the loaded window fades in; cards there are not built.
- Edges are separate shapes, because a `Canvas` cannot interpolate. Their animatable data is the
  two cards' origins, so the path is derived each frame by the same geometry as at rest.
