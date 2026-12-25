# 3635: what the second develop attempt runs on

Context: both sessions of a two-attempt round (decision 1410) used one account, model and effort,
so they could not show whether another model rescues a task.

Decision: three project keys, `attempt_b_account`, `attempt_b_model`, `attempt_b_effort`.

- A named account that differs from A's does not inherit A's model: without `attempt_b_model` it
  uses its provider's tier mapping (or the account's own model). It inherits A's effort only on the
  same provider.
- The account must be allowed by `agents`, `agents_deny` and `accounts`. An adapter without the
  guard hook that is not the project's preferred one needs `<adapter>-without-guard-hook`, also
  where the default adapter set would not ask. An `account` pin does not forbid it: naming a second
  account is the owner saying so.
- With no account, model and effort are checked against the preferred provider. If A was routed to
  another provider at run time, a value that does not fit is dropped with a log line.
- No fallback: a held second account means one session, never another account.
