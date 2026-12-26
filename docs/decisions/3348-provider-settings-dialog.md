# 3348 — Provider settings dialog in the Swift monitor

The gear in the LLM Providers header opens one dialog with a tab per account:
name, pause, sessions and the tier-to-model mapping. The mapping belongs to
the adapter, so the dialog says "shared by every <adapter> account" and a
choice changes every account of that adapter. Effort and project overrides are
read-only; a model that does not take the cell's effort drops it and the
daemon's note is shown above the list. The layout rules (row order, names,
dropdown entries, popover text) live in MonitorCore (`ProviderSettings`) so the
Compose monitor can mirror them. The dropdown's "Built-in (<model>)" names the
model only while the cell is still the built-in one, because the view does not
carry the built-in model of a changed cell.
