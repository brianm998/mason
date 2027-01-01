# 2809: the landing exit tier adds the map's picks to the batch's own scripts

Amends decision 2200 (the landing exit tier runs only the batch's own scripts). Owner-approved
(testing audit 2026-12-14, item A8): it changes a gate (what landing runs) and a budget (the exit
tier's time). The picks' budget is now the target of decision 4757.

Rule: `exit-scripts-landing` runs the batch's own scripts and reds (as in 2200) plus the scripts the
exit-coverage map picks for the batch's changed paths (`exitcov::decide` with `only` = the diff's
paths, then `exitcov::landing_picks`). It never adds: a script the map picked only because it is new,
edited or not in the map (the own ones, or unmeasured, of which the map holds many), one marked
`# mason: cargo-only` (cargo credit answers it), or one already in the list.

Budget: the tier's 20 min limit minus the runner's 120 s margin = 1200 - 120 = 1080 s of serial
weight (`scripts/exit/weights.txt`, 60 s for an unweighted script, as the shard planner counts), less
the own scripts' weight, which is reserved first. Picks are taken highest failure count first
(`scripts/exit/failures.txt`, lines `sNN count`), then the cheaper script, then the name; the first
that does not fit ends the list. The rest are named in the batch's notes as "left to the nightly: N
scripts" and run in the nightly `[schedule.full-ci]` run.

No map, a map older than `MAX_AGE_SECS` (7 days), or a diff git cannot read: the tier behaves as in
2200 (own scripts only), and the note says why. Never "every script".

Not done: no per-script failure count is kept anywhere yet, so `failures.txt` does not exist and the
order falls to weight until one is added (the 69 scripts that failed in two or more tasks are not
yet listed). Cargo-only marking is read from the `# mason: cargo-only` header, so audit items E3 and
E5 change only which scripts carry it.

Credentials of the exit-coverage push: the shard push (`remote::push_once`) and the covmap push are
the same code with the same site (`site_for`, `with_site_env`); no code difference was found. Git
gets its credentials from the daemon's global config scoped to the remote (`credential_helper` in
`~/.config/mason/projects/<P>.toml`, `mason doctor`); the failure of 2026-12-14 predates the helper
for https remotes (2026-12-12). Not verified live.
