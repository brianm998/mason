# 2379: a pause moves a step that has no session; gate waits are provider waits

A pause is "don't use this account". Steps reuse the task's chosen account, so a pause left
steps waiting for hours and invisible. Decision: before a step with no session waits at a
manual hold, it is placed by the same router (`move_target`, spend policy included) on an
account that accepts; otherwise it waits and is listed as a provider wait on the account's card.
Usage-limit holds are unchanged. `holds.rs` is not touched.
