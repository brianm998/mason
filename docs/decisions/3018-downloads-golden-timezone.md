# 3018: test fixtures use instants that do not depend on the machine's zone

Decision: a fixture whose date is rendered in local time uses noon UTC, not midnight, so the date is the same from UTC-12 to UTC+11.
The goldens stay as they are.
