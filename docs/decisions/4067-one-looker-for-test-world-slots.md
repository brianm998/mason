# 4067: One process on the machine looks for a test world slot

Decision: waiting for a slot in the test-world directory goes through a second lock, `looker.lock`.
Only its holder looks at the slot files. The others block in `flock` on it, on a helper thread, so
their patience still runs out, and the kernel hands the lock on when the holder's process dies. The
holder gives it up when it gets its slot, gives up, is at its share or is yielding. A process at its
share leaves it alone for 250 ms, or until it lets a slot go.

The slot and presence files are unchanged. A build without the role looks for itself beside it.

Alternatives: longer pauses between looks (the cost still grows with the square of the waiting
processes); a blocking `flock` on the slot files (waits for one slot, not any, and cannot see the
share grow). `flock` does not serve waiters in order, so which process looks next is not defined, as
which one won a free slot was not before.
