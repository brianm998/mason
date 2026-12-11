# 2135: release e2e steps avoid pipes into head and pass --data-dir

Decision: write listings to a file then `head` it; start masond on Windows with an explicit `--data-dir`. A static check keeps both from returning.
Why: `head` closing a pipe fails the writer under pipefail; masond ignores `MASON_DATA_DIR` for daemon.json placement (same cause as #2297).
Trust: `.github/workflows/release.yml` is protected; owner approval needed.
