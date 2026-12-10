# 2010: The Swift top bar draws a card per LLM account

Status: accepted (task 2188).

## Context

The top bar printed a block of usage text per account. The owner wants "LLM providers:" and a
small card per account with its name and a status symbol, coloured by whether it can take work.
The daemon already decides the `level`, `label` and `level_text` (decision 2003).

## Decision

- The level → symbol, glyph and colour family mapping lives in MonitorCore (`ProviderLevel`,
  `ProviderTone`) as plain values, so it is unit-tested without a view and the iOS app shares
  it. An unknown or empty level word is `unknown` (grey, question mark).
- The view picks theme colours for the families: green `ok`, yellow the theme's `slow` amber,
  red the theme's `attention` red (the theme has no separate error colour), grey `muted`.
- Cards are stacked vertically in the owner's priority order and are fixed size; the label and
  every card open the providers page. Hover is `.help(level_text)`; the accessibility label is
  "<label>: <level_text>".
- `UsageView.top_bar` is no longer read by the Swift client.

## Consequences

The Compose client still draws the text until task 2189. The bar's height grows with the number
of accounts (one card row each), as the text did with one or two lines per account.
