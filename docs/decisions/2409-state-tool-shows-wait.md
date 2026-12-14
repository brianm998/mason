# 2409: the read-only state tool shows the wait and the restart verdict

Sessions that cannot read the broker wait misdiagnose it and retry refused restarts. The state
tool and the health prompt now show the wait and the verdict of `restart::judge` for
`Actor::Automated` (health has no actor of its own; it is automated). `restartguard::facts` takes
`&Daemon` so the tool can call it. No gate or trust file changes.
