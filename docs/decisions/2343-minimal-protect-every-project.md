# 2343: hold `.mason/**` and `.github/workflows/**` in every project

Decision: a project without `[self]` holds changes to `.mason/**` and `.github/workflows/**` for
the owner, using a second, minimal compiled list beside MASON's `PROTECTED`, with no weakening scan.
Why: one task could loosen the gates every later task in that project is judged by, with no hold
and no record. Opt-out: `protect_minimal = false` in the registration.
A branch handed over with `mason task submit` is judged as before (decision 2019 as amended).
