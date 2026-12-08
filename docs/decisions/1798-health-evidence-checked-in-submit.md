# 1798: check health proposal evidence in submit_health

Decision: validate evidence with a daemon-side validator on the health contract, not in
adapter-api's `health_problems`, because adapter-api does not depend on mason-core and
contract.rs is protected. The same validator mechanism diagnosis contracts use.
Consequence: a session sees the refusal and can fix it; filing still re-checks.
