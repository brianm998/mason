# 1616: free and credits accounts, with a description

Status: accepted (task 1631).

Decision: an account's price category is `billing`: `free`, `subscription`, `credits` or `api`. The adapter-api `BillingKind` stays `Subscription | Api`; the daemon maps `free` to `Subscription` (it may have rate limit windows) and `credits` to `Api` (charged per token). `Billing::metered()` is the test for per-token cost in views.

`overage` is refused outside `subscription` now, instead of being ignored.

Secrets stay out of `providers.toml`: `env_file` is a path, the views show the path only, and a URL with a login in `endpoint` is refused. A relative `env_file` is resolved against the config directory in `load`; `parse_providers` stays pure.

Account description (`tier`, `speed_tps`, `context`, `where`) has registry defaults, tracked per key in `Account.defaulted` so views can say "default" and the proxy can tell what the owner chose.

Why not new `BillingKind` variants: every adapter's `usage_model` would need to say something for them, with nothing new to say.
