# 3884: ask the base when every probed member is red (#3991)

Rule: a red search without failing tests by name that finds every member it probed red alone asks the base once before blaming any of them.

Why: a red base looks exactly like that. A green probe already shows the base is not red, so no other case needs the extra run.

Trade-off: with a green base the red members are blamed at once and the member not probed stays for the next round, as when only some probed members are red. The halving search that used to run here also tested that member.
