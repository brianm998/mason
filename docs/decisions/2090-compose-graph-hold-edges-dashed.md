# 2090: Compose task graph draws file-hold edges dashed

## Context
The daemon sends file-hold edges (`kind == "hold"`, #2253). Decision 2088 draws them dashed in the Swift monitor; the Compose monitors drew them like blockers.

## Decision
- The kind travels with the geometry (`GraphEdgePath.kind`, `GraphStripSegment.kind`), so it is testable without drawing.
- Same dashes as Swift: 5/3 on the page, 2/2 on the Home strip; colour, width and arrowhead unchanged.
- Unknown or empty kinds draw solid, as before.

## Consequences
No features.toml entry: the feature is unchanged in what it offers.
