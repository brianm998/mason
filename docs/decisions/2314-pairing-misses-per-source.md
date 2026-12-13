# 2314: pairing misses are counted per source

A global miss counter let any host stop all pairing by sending wrong codes. Misses are now counted per source (IPv4 address or IPv6 /64) with a doubling backoff, and never touch a pending code. To bound guessing from many addresses, 100 misses since the newest code voids the codes and shows an alert. Both listeners cap connections (64, and 8 per source) before the TLS handshake and time out slow request heads, and the pairing banner names the source address. Code length, TTL, one-time use and the open pairing routes are unchanged. Done in s2539.
