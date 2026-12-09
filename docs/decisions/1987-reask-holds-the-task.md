# 1987: a re-asked question holds the task

The agent's second repeat of a question after an owner answer is not acknowledged: the question is replaced by a card (key `reasked`) naming the question and the answer, and the task waits for the owner. An owner answer to any question resets the count. Acknowledgements carry the owner's original answer once. `decisions.txt` skips an identical Q/A and a develop prompt includes its last 32 KB. This adds a stop, not a weakening; no protected file is touched.
