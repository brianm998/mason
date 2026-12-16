# 2764: allowlist `compile_only` instead of editing `.mason/mason.toml`

`.mason/mason.toml` is protected, so a task cannot set `compile_only` there. Listing the key in
`docs/unused-keys.txt` as PENDING keeps the unused-keys test green and guards the key again once
the line is deleted after the owner's edit.
