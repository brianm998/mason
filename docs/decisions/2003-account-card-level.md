# 2003: The daemon decides each account's card level, label and remaining capacity

Status: accepted (task 2186).

## Context

The monitor's top bar printed usage lines per account (`UsageView.top_bar`). The owner wants a
small card per account coloured by whether it can take work, and a providers page with what is
left. Every client must draw the same colour and words, so the daemon decides them, as it does
`availability`. Credit left, the cycle reset and a projected run-out were not sent at all.

## Decision

- `providers.toml` takes an optional `label` per account: one line, not empty, at most 60
  characters (the length cap is ours, to keep a card readable). `ProviderStatus.label` (40) is the
  label or the account name. The settings view's `accounts` rows carry it too.
- `ProviderStatus.level` (41) and `level_text` (42) come from one pure function,
  `provider_level::level`, in this order: availability not `accepting` gives its own word
  (`full`, `waiting`, `paused`, `down`, `not_logged_in`; an unknown word gives `unknown`); no
  report yet gives `unknown`; work billed extra gives `extra`; a window whose state is `warning`
  or whose fraction is at or past `warn_at`, or a credits/api spend at or past `warn_at` of its
  amount, gives `low`; else `ok`.
- "No report yet" means a non-metered account with no snapshot whose adapter reports windows.
  Api and credits accounts, and local or node-hosted model accounts, report nothing by nature
  and count as reported.
- An `api` account always has `costs_extra_now` (decision 1623: it is billed per token). That is
  its normal state, not news, so it never makes an api account `extra`; otherwise every api card
  would be yellow forever and its `low` rule could never apply.
- `SpendView` gains `has_credit_left`/`credit_left_usd`/`cycle_resets_at` (credits) and
  `has_budget_left`/`budget_left_usd` (api with a budget), floored at 0. The view now reads
  usage runs back to the earliest credits cycle start, which can be before the month start.
- `UsageWindow` gains `has_runs_out_at`/`runs_out_at`/`runs_out_text`, from the pure
  `pressure::runs_out_at`: the rise from the oldest reading of the window's current period
  (`resets_at - length_secs`) to the newest, projected to 100%. Unset without a percent, without
  a rise, or at 100% already (the window's state says that). It lives in `pressure.rs` so the
  provider proxy can use it for routing.
- `top_bar` stays, marked deprecated in the proto comment.
- Clock times in the texts are UTC ("Resets at 15:00 UTC"), as every other usage text
  (decision 0045).

## Not verified

Nothing was run by hand; builds and tests ran through the pipeline's checks. No client draws the
new fields yet (tasks B, C, E, F). The `down` text's "checking again" comes from the hold's next
probe; a local model server found down by a probe has no hold, so its text has no such clause.
