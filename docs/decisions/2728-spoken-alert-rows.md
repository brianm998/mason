# 2728: the target of an announcement is derived, not stored

Status: accepted.

The announcements table has no payload column. Storing a target would need a migration, and the
target follows from the key, which is already stored. The daemon computes it when a monitor claims.
A summary's parts are kept in memory only: a summary is old news after a restart.
