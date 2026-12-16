# 2666: session limits are stepped per provider

The total of the cards' limits is not a limit the daemon has, so a stepper on it could only move
one arbitrary provider. Each card steps its own `llm:<name>` limit; the total is shown read-only.
Paused or not-logged-in providers keep their stepper because the limit applies on resume.
