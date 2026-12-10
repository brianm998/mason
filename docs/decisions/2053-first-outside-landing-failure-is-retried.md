# 2053: a first outside landing failure is retried, not diagnosed

Status: accepted.

A landing failure of class Outside was diagnosed whatever its history. The card's recommendation
("file a ticket, then retry") is not `retry`, so `diagcause::held` held the automatic retry for
up to the card TTL, and the diagnosis changed nothing (star #2156 waited 33 minutes).

Decision: `trigger_for` treats landing like any state: Outside is diagnosed only when repeated
(`Trigger::Repeat`); other landing failures still get `Trigger::Landing`. We did not change
`held`: a repeated outside failure is where a card is useful and holding the retry is intended.
