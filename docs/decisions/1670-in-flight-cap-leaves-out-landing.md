# 1670: the in-flight cap leaves out tasks waiting to land, and an alert says when it idles runners

Decision: a task in `Landing` no longer counts toward `max_in_flight`. A task waiting in the landing queue needs no agent and adds no checks of its own (its batch runs one at a time), so it should not take a slot from work that does. A task sent back from landing to develop counts again; running work is never stopped, so the count can then exceed the cap until tasks finish. The stuck-oldest alert (1346) still covers landing tasks.

- On 2026-12-05 `mason` sat at `max_in_flight = 10` with 12 counted (4 developing, 1 testing, 7 landing) while 13 of 18 runners were idle and nothing was waiting; nothing told the owner.
- New alert (kind `long_wait`, key `in-flight-cap:<project>`): the cap has held at least one queued task, held by nothing else of the admission holds checked here (check queue, file overlap), for 30 minutes, some node has a free job slot or the `gha` pool is below its limit, and no request waits for any resource. It names the project, the cap, the held count, the free capacity and the `mason project set` command. It clears when any of those stops being true. It only informs; MASON never raises the cap.
- "In flight" is defined in the help text of `mason project set` and the `config.rs` field as the tasks not landed, failed or canceled, leaving out those waiting to land.
- This loosens a limit on admission, so it needs the owner's approval.
