# 2440: Gate node_doctor's password file code by platform

Status: accepted

The password file is only ever used on Unix nodes. Off Unix, `read_pass_file` refuses ("needs a Unix node") without touching the disk, and `effective_uid` returns 0. This keeps the call sites free of cfg attributes and the Windows build compiling.
