# 2863: one Express button per landing card

Decision: the desktop monitors offer one Express button per project landing card instead of many Land now
buttons plus a Testing pause button. Its dialog asks one question and has two choices, Land now (checkbox
list; one `land_now_batch` when the whole running batch is checked, otherwise a `land_now` per task) and
Testing pause (the existing dialog). Outcome text is computed from card fields on the client.

Why: two overlapping ways to go faster with no guidance confused the owner. Phones are left for a follow-up.
