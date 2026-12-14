<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2532 Scope definition changes to their suites

Status: proposed

Task #2751. A suite edit selects the named suite. An impact entry edit selects the names listed on both sides, including entries with overrides. The classifier loads and validates both definitions and compares the source values outside the suite and impact entries. A missing or invalid definition, or a change outside those entries, requires all suites.

The daemon combines this result with selection from the trusted impact map. An unmapped ordinary path still requires all suites. The definition path stays unmapped so a caller with only path names selects all suites conservatively.

A suite selected by a definition edit runs whole. A task can use an edited suite command after approval of its exact head. A landing assembly can use it once the assembled entry changes match approved changes from its included task heads. The scoped commands use the live or pinned definition for environments, bindings and the ordinary impact map. Proof produced by a candidate suite stays out of the shared tree-and-suite evidence and base greens.

Maintenance checks and explicit check filters continue to use the trusted definition. Check explanation can show added suites before approval, with the reasons for selection. The MASON test step and landing verification supply executable proof from approved heads.

The stage note records which verification ran in development.
