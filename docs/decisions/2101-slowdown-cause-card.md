# 2101: slowdown investigations reuse the cause card

A slowdown finding is investigated by a cause session (`diagcause`) rather than a new mechanism:
same read-only session, same decision card, same daily budget. The card hangs on the finding's
proposal task, since a slowdown has no failed task, and the false alarm is the existing `close`
action read as "close the finding" on such a card, so the protected `contract.rs` is not touched.
The cost is that ranked causes and confidence live in the summary text, not in fields. The facts
are saved as `facts.json` beside `answer.json` so that later eval cases can replay the question
after the timing samples have been pruned.
