# 2499: the Instructions dialog has one answer box and one Send

Decision: the box's text rides in the answer's `context`, Send is enabled when every step is settled or the box has text, and unticked steps go as `pending`.

The old chat box opened a steps session and had its own Send, next to "Done: send answer", so it was unclear where pasted output belonged. The agent now decides whether the answer is enough and asks again on a new card; the dialog does not judge the text. `writeToStepsChat` and the daemon endpoint stay for other callers.
