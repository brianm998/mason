# 2967: windows-check is landing's alone, and the lint tier credits what is proved

Summary: `windows-check` leaves the test step (landing's clients tier and the post-land CI keep it), and the landing lint tier skips fmt and clippy a whole run already proved on its tree, and every cargo check for a batch with no Rust.

`windows-check` (up to 40 min on windows-2022) ran in every test step that touched `crates/**`, and the
landing lint tier then reran fmt and whole-workspace clippy that the test step had already proved green
on the same tree. Now:

- `.mason/mason.toml`: `windows-check` is not in `[step.test] suites`, `[binding.portability]` is gone,
  so no run_check or test step runs it. The impact lines stay: landing's `clients` tier still picks it
  once per batch for a union that touches Rust or a manifest.
- `lint_credit` (`suites/green.rs`) gives the lint command `MASON_LINT_SKIP_FMT`, `_CLIPPY` and
  `_CONFORMANCE`; the `lint` suite's command honours them. fmt and clippy are skipped when
  `built_on_tree` (the green store of decision 2920) holds a whole run of that suite on the batch tree;
  all three are skipped when no changed file touches Rust (conformance still runs for a `clients/` file).
  No known files means nothing is assumed. The shell guards always run.

Limits: the folded batch tree equals a test step's tree only for a lone landing on an unmoved base. The
test step narrows clippy to the changed packages, which records no complete listing, so clippy is
credited only after a whole clippy run. Protected paths (`.mason/**`, landing.rs, suites/**) need the
owner's approval.

Superseded in part by 4756: `windows-check` is back in the test step. The lint credit stands.
