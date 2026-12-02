# 1558: write a diagnosis row and its card in one store write

Decision: the card is built inside the insert's writer call (savepoint) from `last_insert_rowid`,
so the card keeps its id and no read sees a pending row with an empty card. Rejected: dropping the id
from the card (changes the card format the monitor reads).
