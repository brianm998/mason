# 4108: what error a known-red entry holds

- The parser's placeholder `matched fail_regex` is no error, when read and when written.
- An entry with no recorded error still excuses by name.
- An entry already on the ledger takes an error only from a run at the base, never from the run
  on the change under test. An empty one is filled by the first base run that shows the test red.
- While the base is run anyway for other tests, the ledger's tests with no recorded error are run
  with them. They stay excused by name in that round.
- No base run is started only to learn an error: entries for whole exit scripts record none on
  purpose, and the ledger exists to save those runs. So an entry whose test fails alone keeps
  excusing by name until a full, post-land or `~ledger` run, or another base red, shows it.
