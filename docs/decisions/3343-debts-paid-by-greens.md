# 3343 — Debts are paid by greens only

`[debts] pay` in `daemon.toml` is `"settle"` (default) or `"repay"`. Under
`settle`, `file_due` files no repay task and `apply_share` holds no debt
share; `settle_debts` still runs every `debt_interval`. Repay tasks already
open finish. `mason debt run`, the Pay button and `request` still file one.
`mason debt list` and status show "paid by greens only (pay = settle)".

Why: with a thousand open debts the repay tasks re-ran the same suites on
nearly the same tree, and their reserved share held runner units. Greens
settle far more. Existing repay tests set `pay = "repay"`.
