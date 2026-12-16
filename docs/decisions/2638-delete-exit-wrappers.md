# 2638 Delete exit scripts that only run other exit scripts

Decision: delete s452, s914, s418, s1348 and the loop in s449. Each called script is an ordinary script of
the nightly's shards and still runs once on its own, so no check is lost; s418 and s1348 checked nothing.
Saves about 2,150 s per nightly. See docs/stages/s2885.md.
