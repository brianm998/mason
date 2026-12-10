# 2037: Compose task graph card fit

Status: accepted (owner, 2026-12-09)

The Compose and Android graphs take the Swift card fit: the project always on the key line, fixed gaps (slot 12, lane 20), arc top at most 14 above its lane (`ARC_RISE` 14, control point at twice that), 5 dp under the bar, and a title that may drop to 0 lines. Android is marked done because it uses the same `TaskGraphGeometry` and the same card text rules.

Not verified: the tests were not run in the authoring session.
