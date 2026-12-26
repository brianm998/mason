# Installing MASON

Three routes: a package from the download page, the install script, or building from source.
The CLI and daemon are `mason`, `masond`, `step-host` and `mason-mcp`; after installing, run
`mason init` in your project. The install script runs as you, never as root, and edits your shell
profile only if you say yes (below).

## Packages (start here)

Get them from the [download page](https://brianm998.github.io/mason/) or the
[releases page](https://github.com/brianm998/mason/releases).

| System | CLI and daemon | Monitor |
| --- | --- | --- |
| macOS | `mason-<version>-macos.pkg` | `MASON-<version>-macos.dmg` |
| Linux x86_64 | `mason_<version>_amd64.deb` | `mason-monitor_<version>_amd64.deb` |
| Linux arm64 | `mason_<version>_arm64.deb` | none published |
| Windows (x86_64) | `mason-<version>-x86_64-windows-setup.msi` (preview) | `MASON-Monitor-<version>-windows.msi` |

Each release also has a `.tar.gz` of the CLI and daemon per macOS and Linux target, a Windows
`.zip`, and `SHA256SUMS` with its signature `SHA256SUMS.minisig`.

**Windows:** the monitor works. The daemon is a preview and cannot run pipeline steps yet.

## Install script

```text
curl -fsSL https://raw.githubusercontent.com/brianm998/mason/develop/scripts/install.sh | bash
```

macOS and Linux only. It installs the latest release, and refuses one older than the `mason`
already in the prefix unless you name it with `--version`. **Known problem:** with
`--version X.Y.Z` the script looks under the tag `vX.Y.Z`, but releases are tagged with a build
number (`vX.Y.Z-B`), so a chosen version cannot be downloaded from the published releases yet.

## Build from source

`cargo build --release --workspace --bins`, then put `target/release` on your PATH.
(`cargo install mason-pipeline` does not work: the crate is `publish = false`.)

## What the install script does

```text
bash install.sh [--version X.Y.Z] [--prefix DIR] [--base-url URL] [--profile|--no-profile]
```

It downloads `mason-<version>-<target>.tar.gz` and `SHA256SUMS` from the release folder, checks
the archive's SHA-256, and only then copies the binaries into `<prefix>/bin` (default
`~/.local/bin`). A mismatch, or a release with no checksum file, installs nothing.

**The `mason` shell function.** Several `mason` binaries can exist on one machine, and the one on
PATH is often not the one the daemon runs. When stdin is a terminal the script asks whether to add
a `mason()` function to your login shell's profile (zsh: `~/.zprofile`; bash: `~/.bash_profile` if
it exists, else `~/.profile`; anything else: `~/.profile`; the question names the file). The
function runs `<data dir>/runtimes/<contents of runtimes/current>/mason`, which self-update moves,
and falls back to `~/.config/mason/bin/mason` when `runtimes/current` is missing. The data dir is
`~/Library/Application Support/mason` on macOS and the XDG data dir on Linux. It is appended
between `# >>> mason >>>` and `# <<< mason <<<`; a block already there is replaced in place and
nothing outside the markers is touched. `--profile` says yes without asking, `--no-profile` says
no, and a non-interactive run (or `--yes` alone) edits nothing.

**Signature and checksum.** The script has the owner's minisign public key pinned. Before it
believes `SHA256SUMS` it checks `SHA256SUMS.minisig` against that key, and it refuses to install
(nothing is copied) if `minisign` is not installed, the release has no signature file, or the
signature does not verify. Install [minisign](https://jedisct1.github.io/minisign/) first. Then it
checks the archive's SHA-256 against `SHA256SUMS`. `MASON_MINISIGN_PUBKEY` replaces the pinned key
only with a `file://` base URL; with any other it is ignored.

## A `mason` that is not MASON

Dart's `mason_cli` also installs a command called `mason`. After installing, the script asks the
first `mason` on your PATH what it is (it runs `--help` and reads the first line, rather than
guessing from the name) and, if it is not this program, says so with the ways out:

- put MASON's folder first on PATH: `export PATH="$HOME/.local/bin:$PATH"`
- or call it by full path, or an alias: `alias mason-pipeline=$HOME/.local/bin/mason`
- or remove the other one: `dart pub global deactivate mason_cli`

`mason doctor` makes the same check at any time.

## First run

```text
cd my-project
mason init            # the eight questions; or: mason init --workflow solo --yes
git diff main...mason/setup && git checkout main && git merge --ff-only mason/setup
mason service install # start the daemon at login; restart one already running: it reads projects at start
mason init --prove-only
```

`mason init` writes `.mason/` and the "Filing work" notes on a new branch, `mason/setup`, made in a
temporary worktree: your working tree, your current branch and your remote are not touched. You
merge it when you have read it. See `mason --help` for every flag; each question has one.

`mason adopt` registers a project that already has a `.mason/` (it never writes `.mason/`).
`mason remove --yes` deletes the project file, `.mason/` and the notes, and leaves tracker tasks,
git branches and machine-wide settings alone.

The example workflows are in `templates/` (MIT licensed, so copying them creates no obligation).

## Claude credentials (`claude.env`)

Agents use the login of the `claude` CLI, unless `~/.config/mason/claude.env` (beside the other
config files) exists. Put the token from `claude setup-token` in it and `chmod 600` it:

```sh
export CLAUDE_CODE_OAUTH_TOKEN=...
```

Only `ANTHROPIC_*` and `CLAUDE_*` lines are read, and nothing is expanded. The file is read each
time a session starts or resumes, so a new token needs no restart. When it sets a token or an API
key, any inherited from the daemon's environment is dropped; a project's `[agent_env]` still wins.

### Monthly API credits (Max, Ultra, Team)

Claude Max includes $100 a month of API credits (Ultra $200, Team per seat), claimed by linking a
Claude Console organization in claude.ai billing. They are used only by a session that runs on that
organization's API key; signed in with the plan, MASON draws on subscription limits and the credits
expire every billing cycle unused. Put the key in an env file (`ANTHROPIC_API_KEY=...`, `chmod 600`)
and add to `providers.toml`:

```toml
[provider.credits]
adapter = "claude"
billing = "credits"
monthly_credit_usd = 100
cycle_day = 1          # the day your billing cycle starts, 1-28
env_file = "credits.env"
```

The account never uses an OAuth token. At `warn_at` of the amount you are warned; at the amount, or
when the API answers "credit balance is too low", the account is held until the next cycle day. Set a
Console workspace spend limit equal to the amount so nothing is charged by accident. `mason doctor`
reminds you when a Claude subscription account has no credits account.

After any edit of `providers.toml` by hand (a new `env_file` or `cycle_day`, a changed `priority`,
`warn_at` or `overage`), run `mason provider reload`. It reads the file again and applies it with no
restart; a file the parser refuses is reported and nothing changes.

## Reaching the daemon away from home (Tailscale)

A phone paired on the home Wi-Fi finds the daemon as `<host>.local` (mDNS), which works only on that network. To check from elsewhere, put the Mac and the phone on a private overlay network such as Tailscale. Nothing is forwarded from your router and the daemon is never on the internet.

1. Install Tailscale on the Mac and on the phone and sign both in to the same tailnet.
2. In `daemon.toml`, turn on the LAN listener and name the Mac's tailnet name (or its `100.x.y.z` address):

   ```toml
   [lan]
   enabled = true
   hosts = ["mac.your-tailnet.ts.net", "100.101.102.103"]
   # bind = ["0.0.0.0"]   # the default; list addresses to listen on only those
   ```

3. Restart `masond`, run `mason lan status` to see the hosts and listening addresses, and pair the phone again with `mason pair`. The pairing URL now carries `host=<host>.local` and one `alt=` for each extra host, and the phone tries the local name first, then the others.

If the phone shows "Looking for daemons on this network" forever or will not connect, run `mason lan doctor` (`--json` for a machine-readable list). It checks, from the daemon's side, that the listener is on and bound to a non-loopback address, that it serves the certificate it advertises, that the mDNS registration is visible with a matching `fp`, that each name in the pairing URL resolves and reaches the port, that `[apns]` is set, and which devices are paired. Each failing line is followed by a fix; the command exits 1 if any check fails.

To listen on the Tailscale interface and loopback only, set `bind = ["127.0.0.1", "100.101.102.103"]`. The listener serves paired devices only, whichever address it is on.

## Where Add Project looks for repositories

The monitors' Add Project offers the git repositories one level under each root in `daemon.toml`. The default is `~/git`; `~` is your home directory. A root that cannot be read is reported next to the list and does not stop the others.

```toml
[onboarding]
roots = ["~/git", "~/work"]
```

Restart `masond` to apply a change.
