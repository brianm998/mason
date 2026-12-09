# 1913: handoff stuck paths

Decision: keep `ask` for review agents and make a refused question fail the step; derive the
state an `Answered` enters from the step name's history instead of changing the event; cap
explore returns at 3 in the daemon.

Why: removing `ask` from Review edits a guard file (owner approval); a new field on `Answered`
changes the codec and every literal. A step run's recorded state already tells whether a name
is an exploring step. The cap sits where the agent's request is read, so it can give a reason.

Consequence: a reviewer's question costs a failed step that recovery handles. Not verified
beyond the new tests.
