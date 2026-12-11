# 2127: release jobs that run scripts/ check out the repository

Decision: a job in release.yml that runs a `scripts/` path must have an `actions/checkout` step;
release_workflow.py enforces it. Alternative (inlining apt-update in each job) was rejected: it
duplicates the helper #2303 introduced.
