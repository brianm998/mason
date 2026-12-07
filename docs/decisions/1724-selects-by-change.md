# 1724: A self-selecting suite's task run proves no suite green

Status: accepted (owner approval needed: suites.rs verdict logic and .mason/** are protected).

A suite whose command picks tests from the change declares `selects = "change"`. A task's run of it is treated as narrowed in `record_proof`: no suite green, no size, no evidence, so `suite_proof` cannot pay a debt from it. Runs with no task still record. This removes false proof and adds none. Debts already paid are not reopened here.
