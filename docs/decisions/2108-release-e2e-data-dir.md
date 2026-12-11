# 2108: pass --data-dir to masond in release e2e jobs

Decision: the jobs pass `--data-dir`; masond does not read `MASON_DATA_DIR`. Agent step shells carry
that variable, so a bare `masond` in a test would open the live daemon's data directory.
Not verified: a real dry run.
