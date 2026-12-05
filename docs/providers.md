# Providers

`--model` (or `BLYTE_MODEL`) names the model, and the name picks the provider. blyte reads the
credentials itself; they are removed from the environment of every command the model runs.

| model name | provider | credentials |
|---|---|---|
| `gemini-3.8-flash-high` (default) | Google Gemini; `-low` / `-medium` / `-high` sets the thinking level | `GEMINI_API_KEY` (or `GOOGLE_API_KEY`) |
| `vertex/<model>` (e.g. `vertex/gemini-4-argon`) | Google Gemini on Vertex AI; ADC authentication | `gcloud auth application-default login`, `GOOGLE_CLOUD_PROJECT` |
| `claude-…` or `anthropic/…` | Anthropic | `ANTHROPIC_API_KEY` |
| `openai/<model>` | any OpenAI-compatible API: OpenAI, or a local vLLM or LM Studio server | `OPENAI_API_KEY`, `OPENAI_BASE_URL` (default `https://api.openai.com/v1`) |
| `openrouter/<vendor>/<model>` | OpenRouter | `OPENROUTER_API_KEY` |
| `<name>:<tag>` or `ollama/…` | Ollama, local or cloud; thinking off unless the name ends in `+think` | `OLLAMA_HOST` (e.g. `http://localhost:11434`) or `OLLAMA_API_KEY` |
| `chatgpt/<model>` (e.g. `chatgpt/gpt-5.5`) | a ChatGPT subscription, through the Codex CLI's login | `~/.codex/auth.json` from `codex login` (`$CODEX_HOME/auth.json` when `CODEX_HOME` is set) |

## Choosing an implementer model

In the plan → delegate → review pattern, blyte's model does the implementation, so it should be
**cheap, fast and good at following precise instructions**. It does not need to be good at
planning: the conversation model above it does that.

| model | status |
|---|---|
| **Gemini 3.8 Flash** (default) | default implementer model; fast, low-cost, with built-in list pricing in blyte. Start here. |
| **Gemini 4 family** (`vertex/gemini-4-…`, `gemini-4-…`) | supported with built-in list pricing; well-suited for conversation models and complex tasks. |
| Claude Haiku / Sonnet / Opus, GPT models | supported via `claude-…` / `anthropic/…`, `openai/…`, `openrouter/…`, and `chatgpt/…`. |
| local models via Ollama | supported; useful for simple, well-tested tasks with an enlarged context window. |

## Live SSE streaming

Surface conversations stream model responses token by token over Server-Sent Events
(`GET /api/session/stream`). Native SSE streaming (`Provider::complete_streaming`) is implemented
across:

- **Gemini and Vertex AI** (`:streamGenerateContent?alt=sse`)
- **Anthropic** (Messages API SSE streaming)
- **OpenAI and OpenRouter** (`/v1/chat/completions` SSE streaming)
- **ChatGPT** (Codex Responses API SSE streaming)

Incremental text deltas reach the web surface immediately while the provider is generating, and
tool calls and final usage metadata are emitted as soon as each turn completes.

## Notes per provider

**Gemini and Vertex AI.** Gemini is the default provider. The thinking suffix is part of the name:
`gemini-3.8-flash-low` thinks least and costs least. Thought summaries
(`thinkingConfig.includeThoughts`) are **off by default** to minimize latency; set
`BLYTE_GEMINI_THOUGHT_SUMMARIES=1` to enable them.

Models prefixed with `vertex/` (such as `vertex/gemini-4-argon`) reach Gemini through Vertex AI
using Google Cloud Application Default Credentials (`gcloud auth application-default login`)
rather than an API key. The project is read from `GOOGLE_CLOUD_PROJECT` (or
`CLOUDSDK_CORE_PROJECT`), and location from `GOOGLE_CLOUD_LOCATION` (default `global`). Access
tokens are cached for 45 minutes and refreshed in the background so active sessions do not stall on
token expiry.

- **Vertex AI explicit context caching:** Enabled by default for `vertex/` models. blyte caches the
  stable prompt prefix via Vertex AI's `cachedContents` API so repeated turns reuse cached tokens
  predictably without re-uploading the full system prompt and tool definitions. Control it with
  `BLYTE_VERTEX_EXPLICIT_CACHE=0` (or `false`/`off`) to disable, and
  `BLYTE_VERTEX_CACHE_TTL_SECS` (default `1800`, 30 minutes) to tune the cache lifetime.

**Anthropic.** Streams over SSE and enables prompt caching automatically: blyte marks cache
breakpoints on the tool definitions and the latest message, so each turn pays full price only for
what is new.

**OpenAI-compatible.** Streams over SSE against anything that speaks `/v1/chat/completions`. Point
`OPENAI_BASE_URL` at a local server (such as vLLM or LM Studio) to run open models without an API
key.

**Ollama.** A local model needs its context window set above blyte's fold budget. Start the server
with a larger context and lower the budget:

```bash
OLLAMA_CONTEXT_LENGTH=32768 ollama serve
blyte --model qwen3:14b --fold-budget 16000 "..." --gate "..."
```

Thinking is off by default (it costs turns of time on small models); add `+think` to the name to
turn it on.

**ChatGPT subscription.** Streams over SSE using the login the Codex CLI stores in
`~/.codex/auth.json`. blyte only reads it: it never refreshes or rewrites the token. If the token
is expired or about to expire, blyte surfaces an authentication error and prompts you to run
`codex login` (or use the surface's one-click re-authenticate action). Usage counts against your
ChatGPT plan's limits; when a plan's quota is exhausted, blyte stops at once and says when it
resets.

## Deterministic non-LLM health checks and one-click re-authentication

blyte probes provider credentials deterministically **without making LLM inference calls or
spending tokens** (`crates/blyte-provider/src/health.rs`), with a bounded timeout (default 8 s):

- **Vertex AI:** verifies ADC credentials via `gcloud auth application-default print-access-token`
  and checks that `GOOGLE_CLOUD_PROJECT` (or `CLOUDSDK_CORE_PROJECT`) is configured.
- **ChatGPT:** inspects `~/.codex/auth.json` (or `$CODEX_HOME/auth.json`) for presence and token
  expiration.
- **API-key and local providers (Gemini, Anthropic, OpenAI, OpenRouter, Ollama):** verifies that
  required credentials or local endpoints are present and configured.

In the web surface, `GET /api/health/provider` evaluates the surface model provider, the dispatch
model provider, and any custom CLI auth checks configured under `[[surface.auth_checks]]` in
`blyte.toml` or `~/.config/blyte/auth-checks.toml`. Results are cached for 60 seconds (`?force=1`
or clicking **Re-check** refreshes immediately) and return structured statuses (`healthy`,
`auth_expired`, `connectivity_error`, `misconfigured`).

When a provider or custom CLI session expires, the surface displays a health banner with:

- a copyable recovery command (such as `gcloud auth application-default login` for Vertex AI,
  `codex login` for ChatGPT, or the custom check's `login` command); and
- a one-click **Re-authenticate** button (`POST /api/health/provider/reauth`) that launches the
  login flow asynchronously and clears the health cache once re-authentication finishes.

See [CLI reference — Custom CLI auth checks](reference/cli.md#custom-cli-auth-checks-surfaceauth_checks)
for configuring custom checks.

## Retries and quotas

Burst rate limits (HTTP 429 with a short retry delay), server errors and dropped connections are
retried with backoff (2, 4, 8, 16, 32, then 60 seconds, six times), never past `--max-seconds`.
Streamed Gemini calls fail after `BLYTE_MODEL_IDLE_TIMEOUT_SECS` (default 300 s; Gemini can think
silently before a long reply) of silence with no bytes received, or once `BLYTE_MODEL_TIMEOUT_SECS`
(default 1800 s for streamed calls) has passed. Other providers use `BLYTE_MODEL_TIMEOUT_SECS` as a
whole-call HTTP timeout (default 180 s, with a read timeout 30 s shorter, at least 30 s) for slow
providers such as a local Ollama instance.

Authentication failures and exhausted **quotas** (a daily limit, `insufficient_quota`, or a reset
more than five minutes away) are never retried: the run ends immediately with an actionable message
(and reset time or recovery command when known).

## Cost

When blyte knows a model's list price, the report carries `cost_usd` and `--max-cost` can cap it.
Costs are computed from the provider's reported usage, with cache hits at their discounted price.
Today the built-in price table covers **Gemini 3.8 Flash** and the **Gemini 4** family
(`gemini-4-hydrogen`, `gemini-4-neon`, `gemini-4-argon`, `gemini-4-carbon`, including `vertex/`
variants); for other models `cost_usd` is `null` and `--max-cost` is refused rather than silently
ignored. Token counts are reported for every provider.
