# 3123: an account's label is edited in place

The label is rewritten in `providers.toml` (comments kept) and the accounts reload at once, as for
order and remove. The key name never changes, so projects, holds and usage still refer to it.
An empty label removes the key, so the account is shown under its name again.
