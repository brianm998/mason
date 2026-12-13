# 2307: Random bytes from ring, not /dev/urandom

Decision: `lan::random_bytes` uses `ring::rand::SystemRandom` (already a dependency), which
works on every release target. Startup I/O errors carry the operation and path (`loopback::ctx`).
The ci.yml Windows smoke step is a protected-file change the owner pre-approved for release work.
