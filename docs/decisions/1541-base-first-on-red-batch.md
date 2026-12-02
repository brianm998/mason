# 1541: a red batch asks the base before it splits

Decision: `plan::pin_with` runs the base alone first and settles `Pin::Base` on a red; a green base bisects as before.

Why: batch #1010 spent 155 minutes bisecting before the base run that decided it. The 2026-11-18 rule holds, since blame still applies when the base is green.
