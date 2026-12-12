# 2224: Needs you page lists questions, not tiles

Decision: `SectionPage` sends `needs_attention` to `NeedsYouList`, which reuses `DecisionCardView`
and `ApprovalView` through `NeedsYouQuestions`, also used by Home. Order is `home.attention`.
Why: a tile shows only a title; the owner needs the question and options to answer in place.
Alternative rejected: keeping the grid with bigger cards (still hides the options).
