# 2687: the notes footer is added at write time, not stored in the notes

Status: accepted (task 2526).

The footer is appended to the body sent to the provider and never recorded in the build's
notes. Regenerating or saving an owner edit therefore cannot double it, and the owner cannot
delete it by editing. The file is read from the build's base commit so a draft's footer is
the one its code had. A missing file fails `releasable` before anything is uploaded.

Consequence: the monitor's editor shows only the generated part; showing the footer read-only
beneath it is a client change not made here.
