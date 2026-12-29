# Adding an agent adapter

Every agent adapter is one entry in `ADAPTERS` (`crates/daemon/src/adapter_registry.rs`). The
project file's `provider =`, the `adapter =` of `providers.toml`, the binary key, the network
allowlist's default API host, the billing kinds, the effort levels, the usage model, the
constructor and the doctor's login note all read that entry; error texts list the registered
names. Nothing else matches on the provider.

Steps:

1. Write `crates/adapters/src/<name>.rs` (an `AgentAdapter`) and export it from
   `crates/adapters/src/lib.rs`.
2. Write its stand-in CLI under `crates/adapters/src/bin/`. A test that copies a binary must
   ad-hoc sign it (`codesign -s -`).
3. Add one `AdapterDesc` to `ADAPTERS`: `name`, `bin_key` (such as `codex_bin`), `default_host`,
   `billing`, `skills`, `dialect` (which parser reads its output, its session id
   included), `bin` (the project's path for the CLI), `effort_levels`, `bare` (an
   adapter that starts no session, for its usage model), `build` (from a `Build`: project,
   account, paths, step host, sandbox, egress), `login_note`, and `install` and `login` (the words
   the Providers screen shows the owner; MASON runs neither).
4. If the CLI path is a new project-file key, parse it where `codex_bin` is parsed and add it to
   `projsettings::KEYS`.

`Provider` (`config.rs`) is a registered name; `Provider::Claude` and `Provider::Codex` are
constants for code that means those two.
