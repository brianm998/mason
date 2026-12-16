# 2721: generated module roots resolve by rule

The generated include loads every module file on disk, so a batch-mate's added `mod x;`
line is kept as long as its file exists in the merged tree. We take the generated side
then, and refuse (keep the conflict) for any other edit or a missing file.
Trust: crates/landing/** and .mason/landing.toml are PROTECTED; owner approval needed.
