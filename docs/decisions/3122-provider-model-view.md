# 3122: the provider model mapping view is per adapter and built in one function

Decision: the view of an account's tier mapping is `tiermap::provider_view`, returned as a proto
message at `GET /providers/{name}/models`. The mapping stays per adapter, shared by every account of
that adapter, and the view says so. Project overrides are found by laying each project's own file
over the provider layer, so a cell's source stays that of the machine-wide layer. Models are
listed strongest first.
