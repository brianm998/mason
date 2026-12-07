# 1742: extension notices

## Cause

Projects know things only they understand (star: user horizon submissions waiting for review on the owner's NAS) and have one obvious button for them. An extension could provide step types, adapters, parsers and environments, but nothing that raises a line in the bar, and a banner's only button followed a `mason://` address.

## Decision

An extension may provide `notice:<name>` (protocol 3). MASON asks it `notice.check` every five minutes and after each `command` schedule of the project; while it says `show: true` the bar shows its text with one button, and the owner's click runs `notice.act`.

**Active without a project-file entry.** A parser or an environment is named by the suite or environment that uses it, so a project file says where it is used. A notice has no user: it is wanted for its own sake, and a second line in the project file naming it would only repeat what the approved extension already says. The owner's approval of those exact bytes is the consent; an unapproved provider runs nothing and raises one alert with the approve command.

**The action runs on the coordinator.** It opens things on the owner's Mac (star's review page in a browser from its main checkout), so it must run where the owner is, with `project_dir` = the project's registered `path`. It is owner-only (`attention::is_owner`) and recorded as an intervention.

**What this widens.** An approved extension can now run on a five-minute timer without any task asking for it, and can run a command at the owner's click. The approval rule is unchanged (only approved bytes run, from the approved copy) but approving a notice extension now means approving both of those. A check is bounded at 60 s, one at a time per project, and a failing one raises an alert after three failures rather than staying silent.

Failed checks keep the previous answer, so a flaky NAS does not make the line flicker. The `notice` alert kind is monitor-only by default: it is information the owner can act on, not something to speak or push.
