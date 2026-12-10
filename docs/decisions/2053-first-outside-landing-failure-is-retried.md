# 2053: a first outside landing failure is retried, not diagnosed

Status: accepted.

A landing failure of class Outside was diagnosed whatever its history. The card's recommendation
("file a ticket, then retry") is not `retry`, so `diagcause::held` held the automatic retry for
up to the card TTL, and the diagnosis changed nothing (star #2156 waited 33 minutes).

Decision: `trigger_for` treats landing like any state: Outside is diagnosed only when repeated
(`Trigger::Repeat`); other landing failures still get `Trigger::Landing`. `held` no longer
holds for an open card whose cause is `environment` and whose recommended option is only
`file_task` actions plus one `retry` (the compound `record_verdict` already decides as a retry,
task 2008): the card stays as information and the loop retries. Any other card still holds.

`health::signature` masks commit hashes (hex runs of 7+ characters holding a digit): a retried
landing pushes a new merge commit, and without the mask its failure never matched the first one,
so `repeated` was never true at landing.
