# 1946: reload compares the whole content of each top-level item

- `changed_keys` flattens each top-level item recursively and compares that, so sub-table edits are seen.
- It still returns top-level key names, so `FIXED_KEYS` and the `tracker` check are unchanged.
- Formatting inside a value still counts as a change, as before.
