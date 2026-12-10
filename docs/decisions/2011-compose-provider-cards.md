# 2011: The Compose top bar's account cards draw glyphs and take colours from the theme

Status: accepted (task 2189).

## Context

Task 2186 gave every account a card `level` and `level_text`. The top bar now shows one small
card per account instead of usage text, coloured by whether the account can take work. The task's
table names a Material icon and a text glyph per level.

## Decision

- The level → tone/icon/glyph mapping lives in `clients/compose/core` (`ProviderLevel`) as plain
  values so it is unit-tested without a view.
- The card draws the glyph, not the Material icon: the Compose app has no
  `material-icons-extended` dependency, and nine symbols do not justify a new library. The Material
  name stays in the mapping.
- Tones map to existing theme tokens: green `ok`, yellow `slow`, red `attention`, grey `muted`. No
  new token was added.
- An empty `level` (a daemon before 2186) is `unknown`; an empty `label` falls back to the account
  name and an empty `level_text` to a short sentence per level, so an older daemon still gets cards.
- Cards are ordered by the account's priority, then the daemon's order, as the providers page.

## Consequences

The top bar no longer shows usage percentages; they are in the hover text and on the LLM
Providers page. `UsageView.top_bar` is no longer read by the Compose client.
