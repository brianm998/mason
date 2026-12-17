# 2874: the coverage map run is not a debt

Decision: the map run's hold has kind `map`, is never yielded, and holds `shards` units. A cancel by
MASON (not its limit) is no failure. Reason: it saves more runner time than it uses, and yields
backed the map off to one try a day. Touches protected covmap.rs; needs owner approval.
