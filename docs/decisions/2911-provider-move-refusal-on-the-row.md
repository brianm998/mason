# 2911: the daemon says where a provider move works

The monitors enabled "Move to another provider" from account cards alone, which know nothing of a task's project pin or agent list, so a pinned task showed a live button that the daemon refused, and the refusal appeared only in the page footer.

Decision: the daemon decides per task. `TaskRow.move_offered` (field 39) is the account `Daemon::move_target` returns for a task waiting at a limit, `move_refusal` (field 40) its error text; both empty for any other task. Both clients enable the button only from `move_offered`, label it "Move to <account>", and draw the refusal beside it in the attention colour. A refusal of a click is kept per task and cleared when the next sidebar arrives. Fields are additive, so older clients still work.
