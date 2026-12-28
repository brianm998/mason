# 4054: which listed secrets refuse a release build

Status: accepted (task 4332).

- A name in the train's `secrets` that the token reads as missing refuses `releasable`. A tick
  does not change that.
- A name that cannot be verified refuses only while an open checklist names it and it is not
  ticked. A GitHub outage or a project without a token must not start blocking releases.
- MASON files one owner-action task for missing names that no checklist holds. A name held by an
  open checklist is already asked for. A name held by a canceled one is not filed again (the
  owner said no); the gate still refuses and names it.
- A dry run reports and files nothing.
