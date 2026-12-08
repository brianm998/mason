# 1894: triage and diagnosis settle cards before the owner

The owner picked the agent's recommended option in 82% of answered questions. Triage already
answers with an audit sample and a guard (`triageguard`, unchanged), so it now runs for every
project, on code-class and cause cards, and at the review round cap.

- `[triage] answer` is true unless a project sets it false. Needs the owner's approval (it is
  the switch that lets triage answer).
- A code-class `retry` with a hint is applied by the diagnosis once per (task, failure
  signature, from `health::signature`); a second failure with the same signature is a card.
  Each diagnosis counts against `MAX_PER_TASK`.
- At the review cap triage may pick only "one more round"; landing and cancelling are refused
  in `attention.rs` (a trust file, so this also needs approval).
