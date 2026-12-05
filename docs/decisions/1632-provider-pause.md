# 1632: pause is the owner hold under its own name

**Decision.** A provider pause is the existing `manual` account hold, not a new kind. Only the
wording (`paused by X since T`), the CLI (`provider pause|resume`) and the HTTP endpoints are new;
`account hold|release` stay as aliases.

**Why.** One mechanism already stores the hold across restarts, shows `paused` in availability,
ends by duration, and is ended only by the owner, so a second one would have to agree with it.

**Not verified.** A timed pause's expiry is tested by moving the stored end into the past, not by
waiting. Resuming a provider that holds for another reason (limit, outage) lifts that hold too,
as `account release` always did.
