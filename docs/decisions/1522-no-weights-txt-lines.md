# 1522: no placeholder lines in scripts/exit/weights.txt

Decision: new exit scripts get no line in `scripts/exit/weights.txt`. Unknown scripts weigh 60 and `record-exit-weights.sh` measures them (decision 1325). Appending at EOF makes batch-mates conflict. Recorded as a rule in `CLAUDE.md`.
