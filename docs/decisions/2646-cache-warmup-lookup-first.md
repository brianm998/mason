# 2646: cache warm-up looks the cache up first

Decision: on push, `mason-cache.yml` only looks up the cache and skips the build on an exact hit;
on schedule it restores to keep the entry alive. Toolchain install stays before the lookup
because the cache key depends on the rustc version. Owner approval needed (`.github/workflows/**`).
