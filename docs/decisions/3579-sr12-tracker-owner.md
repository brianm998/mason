# 3579: Who is the owner on a tracker (SR-12)

**Decision.** A tracker author or commenter is the owner only if the login is listed in the
project's `[tracker] owner_logins` or is the tracker token's own account. Comparison ignores case.
With neither known, nobody is. Names from other places, such as `owner_names`, are not consulted.

**Why.** A login means something only on the tracker it belongs to, so trust in it has to be
stated for that tracker.

**Trade-off.** An owner whose token belongs to another account has to list their login once. A
token that belongs to a shared or automation account makes that account's issues the owner's.

**Not chosen.** Editing the list through the settings API: it decides trust, so it stays in the
project file.
