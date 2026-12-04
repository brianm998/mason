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
# sessions = 1                         # the default for a local account
# tier = "local", where = "local"      # the defaults when `server` is set
```

Point a project at it with `account = "local"` in the project file.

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

## Not verified

No real Ollama, llama.cpp or MLX server was run against this; the probes and the Messages API
use are from the servers' documentation as the task gave it. The tests use loopback stand-ins.
