# 1804: File a ticket and retry applies by itself

Status: accepted (stage 1814), pending owner approval as verdict logic.

## Decision

A recommended option of `file_task` actions plus one `retry` is decided as that retry: applied when the failure is outside the task, or when `no_code_change` holds and none was applied in the last day, and not when the retry loop already has one coming. Tickets are filed as proposed. Any other action in the option keeps the card.
