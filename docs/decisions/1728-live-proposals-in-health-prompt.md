# 1728: Health sessions see live proposals

Status: accepted

The health prompt lists live health-filed proposals with their finding keys, and `file`
refuses a second proposal for a finding a live one was filed for unless the submission gives
`differs`. The match is on the session's own `handled` finding keys, not the model's chosen
key or title, which is what let four rewordings through. The refusal only reduces filings,
and the override keeps a real second problem fileable. `similar` is untouched.
