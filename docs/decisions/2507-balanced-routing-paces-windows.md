# 2507: Balanced routing compares used with elapsed

Decision: `balanced` equalises how far each account is ahead of its window schedule, not its
used fraction, so headroom lasts until reset. Windows with no known length fall back to the
old load figure. Other modes are unchanged.
