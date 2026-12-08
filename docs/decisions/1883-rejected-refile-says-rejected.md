# 1883: refiling a rejected proposal says it was rejected

A rejected proposal's task is Canceled, so the task loop would call it "closed". The wording rule: a rejected proposal is always worded as owner-rejected, by the proposal loop; the task loop only words tasks without a rejected proposal row.
