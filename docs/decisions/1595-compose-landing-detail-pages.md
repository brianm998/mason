# 1595: Compose landing detail pages use raw requests and `Page.Section` routes

**Context.** The Compose Landing cards linked to stub pages (#1572).

**Decision.** The three pages ride on `Page.Section` names so no new `Page` variant breaks the phone's exhaustive `when`s. Data comes from the daemon's HTTP routes through the raw command, answers parsed with Wire's JSON adapters. Waive and Pay now show only when the session is the owner and not read-only; Waive asks for a reason in a confirm dialog and is also refused client-side when empty.

**Rejected.** Typed `Command.batch_detail` and friends: no daemon dispatch found for them. New `Page` subclasses: phone breakage.

**Not verified.** No build or run; Swift parity. **Trust.** None.
