# 1590: Compose Landing cards are driven by `LandingView.cards`

**Context.** The Landing page mixed all projects' batches, tasks and debts (#1570).

**Decision.** One card per project from `cards`, ordered by live batches, then task count, then debts, then name; idle projects share a "Waiting" card; widths are kept per project in the preferences, clamped to 280-1200 dp, default 1.2 × the left panel. Logic is in plain `LandingCards.kt`. Targets of the Batch/History/Debts buttons are `Page.Section("landing-…:P")` stubs, so no new `Page` variant touches the phone `when`s.

**Rejected.** New `Page` subclasses now: the real pages come in the next ticket.

**Not verified.** No Gradle build or run here; Swift parity (its ticket had not landed). **Trust.** None.
