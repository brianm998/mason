# 2116: remember the last endpoint that connected

Decision: `PairedRecord.lastGood` holds `host:port` of the last welcomed attempt; the endpoint
order puts it first (adding it if no longer in the list), the rest unchanged. Ordering is a pure
function (`RemoteDiscovery.ordered`). Backgrounding resets the walk without recording, so only a
welcome counts as "good".
