# 1990: a graph card reserves the bar block out of its text room

Decision: the task graph card is a column, text above and bar block (count line, bar, padding) below. Text lines are dropped in the order project, status text, extra title lines; the key line and the bar stay. Card height stays 44 pt: the smallest change that is clean at every zoom. Swift and Compose use the same numbers (`cardLayout`).

Why not raise the card height: at 1x there is no count line and a 6 pt bar block leaves room for key and title; at 1.5x and up the card grows with the scale.

Not verified: real font metrics against the 13 pt line estimate.
