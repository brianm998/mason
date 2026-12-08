# 1818: Intake candidates are listed, filtered ones only counted, alerted once per issue ever

Status: accepted (task #1747).

**Decision.** An open, unadmitted issue is a candidate unless a rule filters it (`ignore_labels`, `ignore_authors`, the token's own account, `[bot]` authors); candidates are listed, filtered issues are counted. The admission rule is unchanged and an admitted issue is never a candidate; the owner's issue without the label under `require_label` is. `Summary.ignored` stays as a total next to the new `candidates`, `filtered`, `dismissed`, `gone`.

**Alert.** One quiet (`notice`, monitor-only) alert per poll with new outsider candidates, summarised when several. The record that an issue was alerted is the store table `intake_alerts`, written when the alert is raised and never deleted, because candidates are held in memory and a takeover would otherwise announce them all again.

**Why.** With every open issue read (R0), listing everything unadmitted would bury an outside user's issues under another pipeline's; filters keep the list to what a person should look at.

**Not decided here.** Actions on candidates (R2), the monitors' pages (R6, R7). The "relevance levels" of #949 do not exist in the code, so the alert kind is the existing monitor-only `notice`.
