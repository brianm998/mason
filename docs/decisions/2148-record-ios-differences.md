# 2148: record the iPhone and iPad differences as data

Decision: each deliberate iPhone/iPad layout difference is a `[feature.*]` row with ios = "difference", plus `[phone.*]` / `[ipad.*]` tables with a platform_reason, rather than leaving ios "todo" or forcing the desktop and Android clients to copy it. Android is "n/a" (not required) because it has no such feature.
Why: the gate stays machine-checked and the reasons are written down.
