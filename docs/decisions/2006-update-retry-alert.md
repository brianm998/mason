# 2006: a self-update failing on an away host alerts after three tries

Context: an update whose build host is unreachable (exit 75, "try again later") backed off
silently; only the owner can restart a relay or wake a host.

Decision: alert from the third environmental failure of one target (the backoff has reached 10
minutes, the host has been away over 15), kind `needs_you`, key `update-retry:<short sha>`. The
alert is derived from `PlanState::retry` each time alerts are gathered, so it clears exactly when
the retry state clears: success, a newer target filed, or a real failure. Fewer tries stay quiet
because brief relay or network blips heal themselves.

Consequence: the backoff schedule is unchanged; the alert shows the next try time it already keeps.
