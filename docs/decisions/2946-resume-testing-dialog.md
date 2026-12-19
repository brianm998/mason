# 2946: Resume testing has its own confirmation dialog

Decision: a paused card's Express button becomes "Resume testing" and opens a dedicated dialog,
instead of the Express dialog followed by a one-line alert. The pause is shown by a yellow label on
the card. Reason: the owner could not tell a project was paused from its card, and the way out was
a second click inside a dialog about something else. Land now stays on a task's own page.
