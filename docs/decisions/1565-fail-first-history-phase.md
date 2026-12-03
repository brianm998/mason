# 1565: keep the history-picked fail-first phase

Decision (owner): keep the history phase and its tests; do not drop it as task #1581 proposed.

Why: removing tests tripped the weakening gate; the owner chose to keep the tests and the
phase. Cost stays: about 8 min per first round, per the 2026-12-02 review. Nothing that
decides pass or fail changed. Not verified: the cost was not re-measured.
