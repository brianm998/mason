# 2943: landing estimates use a median per batch kind

Decision: queued groups are forecast with the median length of landed batches of their own kind
(express, solo, stacked), measured forming to landed, and the estimate names its source.

Why: one median over all kinds hid that express batches with a re-check take several times the
length of a tested solo batch. Falling back to the all-kinds median when a kind has no history
keeps a number on screen, and the text then says so.

Consequence: the "moving develop" re-check add-on uses recent re-checks as its signal; a better
signal (outside pushes) can replace it without changing the views.
