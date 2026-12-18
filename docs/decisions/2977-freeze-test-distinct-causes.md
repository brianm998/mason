# 2977: Freeze test fixture follows the cause count

Status: accepted

Decision: give each fixture entry its own first_error rather than change the ceiling or the assertions.
Evidence: since #3171 causes are counted by first_error; 21 entries with one error are 2 causes.
