# 2316: pin the approved issue text

After approval the task keeps the text the owner read. An outside edit becomes a reporter note
plus an owner alert; an outside close becomes an alert, not a cancel. Unapproved tasks and
owner-trust tasks behave as before (except that a tracker close never deletes a branch).

Choices:
- The pin is the text itself in `Task::approved_text`, rebuilt on replay; `TrackerEdited`
  moves it, so owner edits and CI watch need no new flag, and the tracker poll simply does not
  emit it for outside text. No new event.
- Taking the new text is the alternative the ticket allowed: the owner cancels the task (branch
  kept) and refiles it; no Unapproved event and no owner-only route were added.
- Only approved outside tasks are held. An unapproved outside task's close still cancels it.
- The alert is derived each poll from the world and the listing, so it stands while the
  condition holds and clears when the task ends or the text matches again.
