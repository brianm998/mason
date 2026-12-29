<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4261: a held account with no reset time is checked by routing one task to it

- Once a hold's probe is due and nobody runs it, the account is no longer kept out of routing. One
  task is sent there and claims the probe with its admission or move; meanwhile the account is held
  for everyone else. A refusal doubles the backoff (to 30 minutes), an answer lifts the hold.
- A `limit` hold with no reset time is also cleared when the reset of the fullest window of a day
  or less, in the last stored usage snapshot, passes after the hold began.
- `manual` and `budget` holds stay the owner's. Side sessions never claim a probe.
- No provider session is started only to check an account.

Trade-off: a check costs a real task one refused start when the account is still out. A check-only
session was refused because it spends tokens with no work done.
