# 4776: Landing waits for a parser's approval

A suite read by an extension parser the owner has not approved would be red for that alone.

- The red is never judged. Nobody is blamed, split or sent back, and no cause cap runs.
- A batch waits before the run. It holds no slot and no place in the lane, and nothing is stacked
  on its tree, so a batch that does not need the suite lands meanwhile. It was chosen over taking
  the members that need the suite out of the batch: the batch's run is selected over the merged
  change, not per member.
- In the search for a red's cause the batch does not wait: the time would count against
  `on_red.cause_cap`. It queues its members again without a mark, and the next batch waits.
- The wait ends when these bytes are approved, or when the extension changes, no longer provides
  the parser or is removed, or the suite leaves the run. The ordinary rules then apply.
- One owner card per extension of a project.
