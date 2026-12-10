# 2041: The Compose monitor gets the shared task card

Status: accepted (owner, 2026-12-09; follows 2040)

The Compose monitor ports the Swift shared task card (2040) with the same names and behaviour: `TaskCardSize` (XS 64x28, S 96x44, M 144x64, L 192x92, XL 240x124, XXL 288x176 dp at text zoom 1), `TaskCardContent` (from a `TaskRow`, a `GraphNode` or a `LandedCard`) and `TaskCardLayout.fit` in core, one `TaskCard` composable (fixed box or fluid width, with an accessory slot) and `TaskCardSizeControls` in the app. The task graph draws its cards with it, default S; the saved `graphScale` maps to the nearest size until a size is chosen. The sidebar, stage pages and Landing move to it in later tasks.

The phone graph (Android) keeps its own card and scale, so `android` stays "todo" with a reason in `clients/features.toml`.

Not verified: nothing was built or run in the authoring session; the checks run on a node.
