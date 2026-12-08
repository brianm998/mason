# 1900: s153 follows the test's name, not its old description

The adapter fetches a failed job's log whether or not the judge is on, and the test asserts nothing is judged and the log is kept. The old script wording (no log request) was wrong, so the script changes and the test stays. Renaming the test back would make it describe behaviour the code does not have.
