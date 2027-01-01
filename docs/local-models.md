# Local models through the Claude adapter

A `claude` account with `server`, `endpoint` and `model` runs MASON's agent steps on a model
you host. The Claude Code CLI talks to anything that speaks Anthropic's Messages API
(Ollama 0.14 and later, llama.cpp's server, vLLM), so there is no new adapter: the contract
tools, resume and the stream parser are the same.

```toml
# <config dir>/providers.toml
[provider.local]
adapter  = "claude"
billing  = "free"                      # required for a local account
server   = "ollama"                    # ollama | llamacpp | openai
endpoint = "http://127.0.0.1:11434"    # plain http; a trailing /v1 is dropped
model    = "qwen3-coder:30b"           # the name the server knows
co_author = "Qwen3-Coder <noreply@qwen.ai>"   # required: the model its commits are credited to
# sessions = 1                         # the default for a local account
# tier = "local", where = "local"      # the defaults when `server` is set
```

Point a project at it with `account = "local"` in the project file.

A project that is not pinned to it may still use it. Under the `preferred-normally`, `preferred`
and `balanced` routing modes a local account (`server` or `node`) takes only overflow: a task goes
to it when every other account it could use is held, full, paused or past the mode's usage
threshold. Under `preferred-always` it follows the walk order instead, where the project's
preferred agent comes before `priority`: a local account on that agent is tried before any account
of another, even with the last `priority`.

Without `co_author` the file still loads and the other accounts work, but this account takes no
session: `mason provider list`, `mason doctor` and the Providers screens show the key to add.

## What a session gets

- `ANTHROPIC_BASE_URL` is the endpoint without `/v1`; `ANTHROPIC_AUTH_TOKEN` is the placeholder
  `mason-local`; `--model` is the account's model, and the CLI's other model aliases
  (`ANTHROPIC_DEFAULT_*_MODEL`, `ANTHROPIC_SMALL_FAST_MODEL`) are set to it too, so the server is
  never asked for a Claude model name.
- Inherited Anthropic logins are removed: `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`,
  `CLAUDE_CODE_OAUTH_TOKEN`, `CLAUDE_CODE_USE_*`, `ANTHROPIC_MODEL` and `ANTHROPIC_DEFAULT_*`. The
  default `claude.env` is not read. An `env_file` on the account is read, so a server behind a key
  can keep it there.
- With `network = "allowlist"`, the endpoint's `host:port` is added to that session's allowlist
  and egress proxy, and nothing else beyond the defaults.
- The retry ladder's escalation model is not used: a local account has one model.

## Availability

Before a session is admitted the daemon asks the server one cheap question (5 s limit):

| `server`   | request       | available when                                         |
|------------|---------------|--------------------------------------------------------|
| `ollama`   | `/api/tags`   | answers 200 and lists the model (`name` or `name:latest`) |
| `llamacpp` | `/health`     | answers 200 (503 means it is still loading the model)  |
| `openai`   | `/v1/models`  | answers 200 and lists the model (`id`); for vLLM, MLX servers and the like |

Unreachable, or the model missing, is an `outage` hold on the account: tasks wait with no time
charged, and the account is asked again on the usual backoff (`hold_retry`, doubling to 30
minutes). `mason account release local` asks at once. Ollama's `/api/tags` lists pulled models,
not the ones loaded in memory; Ollama loads on demand, so the first session pays the load time.

## Setting up Ollama on an Apple Silicon node

1. Install Ollama (0.14 or later) and pull a model: `ollama pull qwen3-coder:30b`.
2. Agent work needs a long context; the default is far too small. Set at least 64K for the
   server: `launchctl setenv OLLAMA_CONTEXT_LENGTH 65536`, then restart Ollama (or set
   `OLLAMA_CONTEXT_LENGTH=65536` where it is started). Check with `ollama ps`.
3. To serve another machine, `OLLAMA_HOST=0.0.0.0:11434`, and use that machine's address as the
   `endpoint`. Ollama has no login: keep it on a trusted network.
4. Add the account above. `mason provider test local` runs one real explore session as a
   smoke test against it.

For a 36 GB machine a suggested model is Qwen3-Coder-30B-A3B at 4-bit (about 18 GB, leaving room
for a 64K context). This is a suggestion from the task, not something measured here; a local
model is much weaker than the hosted ones, so expect more send-backs and keep it to small tasks.

## A model on a node

A node (docs/nodes.md) can host the model server, so builds and the model share one Apple Silicon
Mac and the coordinator never needs the LAN to reach it directly. On the node's `daemon.toml`
**and** the coordinator's (same table; the node reports from it, the coordinator resolves and sizes
from it; the node finds its table by its host name, or uses the only one):

```toml
[nodes.marmot]
max_jobs = 4                      # the node's build and test jobs when no session uses the model

[nodes.marmot.llm]
server = "ollama"                 # ollama | llamacpp | mlx
port = 11434
model = "qwen3-coder:30b"
memory_gb = 19                    # what the loaded model takes; for your own budgeting
jobs_while_loaded = 1             # max_jobs while a session runs on the model
```

and in `providers.toml` an account that names the node instead of an `endpoint`:

```toml
[provider.marmot]
adapter = "claude"
billing = "free"
node    = "marmot"                # server, model and address come from [nodes.marmot.llm]
co_author = "Qwen3-Coder <noreply@qwen.ai>"   # required (task 4741)
# model = "other-model"           # optional: another model on the same server
```

- The coordinator resolves `node` to the node's address (the one it already uses for it) and the
  table's `port`; the probe above runs against `http://<address>:<port>`. A node that is not paired,
  or has no table on the coordinator, holds the account as an `outage` and says so.
- The node's status carries `llm`: the configuration, `up`, `state` (why not, when down) and, for
  Ollama, the models loaded in memory (`/api/ps`). `mason node list --json` shows it.
- While an account that names the node holds a session, the coordinator tells the node
  `max_jobs = min(max_jobs, jobs_while_loaded)`, and the configured `max_jobs` again when no session
  uses it. It takes effect with the next status poll; running jobs finish.
- The model port must be reachable at the node's address. A node reached through a loopback relay
  needs that port relayed as well.

### Marmot (36 GB, arm64): Qwen3-Coder-30B-A3B

1. On Marmot install Ollama and `ollama pull qwen3-coder:30b` (about 19 GB at 4-bit), and set the
   context as above (`OLLAMA_CONTEXT_LENGTH=65536`), `OLLAMA_HOST=0.0.0.0:11434` if the coordinator
   reaches it over the LAN.
2. Add the tables above with `memory_gb = 19` and `jobs_while_loaded = 1` or `2`: 36 GB leaves little
   beside the model and a 64K context.
3. `mason provider bench marmot` (below), then a small task.

### Mac Studio (36 cores, 256 GB)

The model is a configuration choice: change `model` (and `server`, `memory_gb`,
`jobs_while_loaded`) in the two tables. Candidates to compare on arrival, from the task: gpt-oss-120b,
a GLM-4.x-class MoE at 4-bit, and Qwen3-Coder-30B-A3B as the baseline. Define one account per
candidate (same `node`, different `model`), run `mason provider bench <account>` on each, read
`mason doctor`, and keep the one whose accepted submissions and passed checks justify its speed. With
256 GB `jobs_while_loaded` can stay high, since the model leaves most of the memory and CPU free.
Which model wins is not known; nothing here was measured.

## What the server does now: `GET /providers/live`

The daemon reads every local model account (`server` + `endpoint` + `model`, or `node`) from one
thread: every 5 s while the account has a session or a client asked in the last 30 s, else every
60 s, with a 1 s limit on each request. It keeps 10 minutes of GPU and CPU points in memory and
stores nothing. `GET /providers/live` answers from the last reading, `mason provider list` prints
one line of it, and `GET /providers` lists no subscription windows for these accounts (they have
none). A figure that is not given is absent (its `has_*` flag is false), never 0.

### The server's figures

| `server`   | read from | gives |
|------------|-----------|-------|
| `openai`   | oMLX's `/api/status`, `/v1/models/status`, `/health` (no login) | model loaded, loaded models, uptime, requests running and waiting, model memory used and its cap, the server's average prompt and generation speed, totals, the process id |
| `ollama`   | `/api/ps` | model loaded, loaded models, memory used (`size_vram`) |
| `llamacpp` | `/slots`, `/metrics` (only when the server has them on: `--slots`, `--metrics`) | requests running and waiting, average speeds, totals |
| `mlx`      | nothing | up or down only |

An `openai` server without `/api/status` (vLLM and the like) gives up or down only. Up or down and
the reason come from the availability probe above.

- **Last stretch speed** (`last_generation_tps`, `last_prompt_tps`): the change of the server's
  token totals, which move when a request ends, over the time since the last reading that found
  it idle. It includes reading the prompt and up to one reading interval, so it reads low.
- **Cache share**: cached tokens over prompt tokens, from the totals.
- **Context**: the input tokens of the newest message of the account's newest running session,
  against the account's `context`.

### The process and the GPU (a server on this machine)

A server on a loopback `endpoint` is measured. Its process id is oMLX's `/health` `pid`, else the
listener on the endpoint's port (`lsof` on macOS, `/proc` on Linux). Its children are included.

- **CPU**: the processor time used between two readings (`proc_pid_rusage`, `/proc/<pid>/stat`),
  in cores and as a share of the whole machine. **Memory**: the physical footprint.
- **GPU** (macOS only): `ioreg -r -c IOAccelerator -d 2 -w0 -l`, no root. The process's share is
  the change of its clients' `accumulatedGPUTime` over the wall time; a counter that went down
  (a client went away) gives no figure for that reading. The machine's figure is
  `Device Utilization %` from the same call.
- Linux and Windows give no GPU figures; Windows gives no process figures.
- Two accounts served by one process both get its figures, with `shared_with` naming the other:
  a process's GPU and CPU cannot be split between its models.

A server elsewhere (a `node` account, or an `endpoint` that is not loopback) gives its own figures;
the process and GPU ones are absent with `on <host>, not measured from here`.

## Stopping and starting the server (macOS)

A local account may name the launchd agent of your user that runs its server:

```toml
service = "com.example.model-server"   # the file is ~/Library/LaunchAgents/<label>.plist
```

It is a label, never a command: letters, digits, `.`, `-` and `_`. MASON's own service is
refused. It needs `server` and a loopback `endpoint`, and only the owner on this Mac can set it
over the API. Other systems refuse the key.

- `mason provider stop <account> [--now]`: from that moment no new session starts on the account.
  With sessions running the server is *stopping* and is unloaded (`launchctl bootout`) when the
  last one ends; `--now` unloads it at once and those sessions end as at an outage. A server
  started by hand is not launchd's, so it keeps running.
- `mason provider start <account>`: `launchctl bootstrap`, or `kickstart` (never `-k`) for a
  loaded agent that is not running. A start while the server is stopping cancels the stop. It is
  *starting* until the server answers; after 2 minutes it *did not start*, with the reason and the
  end of the log file the plist names. A running server is left alone.

Accounts that name the same `service` share all of this. A stopped server is not an outage: its
hold says "stopped by the owner", raises no alert and is not asked again on the backoff. It ends
when the server answers again for any reason, for example when you start it by hand or at the next
login: **a stopped server comes back at the next login** when its plist has `RunAtLoad`.
`mason provider list` and `GET /providers/live` (`server_state`, `server_note`) say the state.

A server that starts at login:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.example.model-server</string>
  <key>ProgramArguments</key>
  <array><string>/opt/homebrew/bin/ollama</string><string>serve</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ProcessType</key><string>Interactive</string>
  <key>StandardErrorPath</key><string>/Users/you/Library/Logs/model-server.log</string>
</dict>
</plist>
```

`KeepAlive` brings a killed server back, which is why MASON unloads the agent instead.

## Measuring: `mason provider bench <account>`

For a model account (`server` + `endpoint`, or `node`). It runs, in order:

1. **Decode speed**: a short prompt, 256 tokens, streamed; tokens after the first divided by the time
   from the first to the last.
2. **Time to first token** at a 30K-token prompt (`--prompt-tokens N` changes it).
3. **Four fixed tasks** in scratch repositories through the real Claude adapter: two explore (a plan
   must be submitted) and two develop (a commit and `submit_change`; a check is run on the result).
   `--server-only` skips them; `--deadline SECS` limits each (default 900).

Each run is one line in `<data dir>/bench/<account>.jsonl`; the decode speed is written into the
account's `speed_tps` in `providers.toml` (comments kept) and the daemon is asked to reload the
providers (if it does not answer, the command says so); `mason doctor` shows the last three runs
of each model account. Run it by hand: it uses the model for several minutes.

## Not verified

No real Ollama, llama.cpp or MLX server was run against this; the probes and the Messages API
use are from the servers' documentation as the task gave it. The tests use loopback stand-ins.
The figures of `GET /providers/live` were likewise not read from a running model server.
