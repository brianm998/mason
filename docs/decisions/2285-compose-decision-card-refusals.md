# 2285: Compose decision card refusals

Decision: the Compose card mirrors the Swift one in words and logic. The 30 s clock is the app's
once-a-second `pulse(nowMs)`, so it is injectable and tests use plain numbers. Option pills stay
enabled while a command is pending, because a disabled control would be silent; the click says
"Still waiting for <label> on this task". Alternative rejected: disabling controls as Swift does.
Not verified: behaviour against a live masond or on-screen.
