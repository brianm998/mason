# 3293: informational notes do not block a quarantine payment

**Context.** An excused suite run carries one note saying why it was excused (base, quarantined
or ran out of time) and may carry others: reused tests, where the run ran, a result kept from
before a restart. Requiring every note to be the quarantine note never matched a real run.

**Decision.** A repay run's excused suite pays when a note is the quarantine note and none is a
base excusal. A timeout excusal has no quarantine note, so it still does not pay.
