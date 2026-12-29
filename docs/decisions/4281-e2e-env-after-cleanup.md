# 4281: what e2e_env gives a script once its root is removed

Several exit scripts remove their root and then run `cargo test`. `cargo` there runs in the
caller's environment, as it did before #4323; the test helpers give each test its own clean one.

Rejected: keeping the clean folders outside the root (nothing would remove them), and editing
each script (the next one written the same way would break again).

The tools linked into the clean PATH are named one by one (`scripts/lib/e2e.sh`). `python3` is
one of them, because the system's is older than the one the scripts need.
