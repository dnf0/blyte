# Providers

The model name (`--model` or `BLYTE_MODEL`) selects the provider. `blyte` reads credentials itself and strips them from every model shell environment.

## Provider routing & credentials

| Model pattern | Provider | Credentials |
|---|---|---|
| `gemini-3.8-flash-high` *(default)*, `gemini-4-*`, `gemini/<model>` | Google Gemini (`-low` / `-medium` / `-high` thinking) | `GEMINI_API_KEY` (or `GOOGLE_API_KEY`) |
| `vertex/<model>` (e.g. `vertex/gemini-4-argon`) | Google Gemini on Vertex AI (explicit caching) | `gcloud auth application-default login`, `GOOGLE_CLOUD_PROJECT`, `GOOGLE_CLOUD_LOCATION` (default `global`) |
| `claude-…`, `anthropic/<model>` | Anthropic (prompt caching) | `ANTHROPIC_API_KEY` |
| `openai/<model>` | OpenAI or OpenAI-compatible (`/v1/chat/completions`, vLLM, LM Studio) | `OPENAI_API_KEY`, `OPENAI_BASE_URL` (default `https://api.openai.com/v1`) |
| `openrouter/<vendor>/<model>` | OpenRouter | `OPENROUTER_API_KEY` |
| `<name>:<tag>`, `ollama/<model>` | Ollama, local or cloud (add `+think` to enable thinking) | `OLLAMA_HOST` (e.g. `http://localhost:11434`) or `OLLAMA_API_KEY` |
| `chatgpt/<model>` (e.g. `chatgpt/gpt-5.5`) | ChatGPT subscription via Codex CLI login (read-only) | `~/.codex/auth.json` (`$CODEX_HOME/auth.json`) from `codex login` |

## Choosing a model

| Model tier | Best for | Notes |
|---|---|---|
| **Gemini 3.8 Flash** *(default)* | Implementer runs | Fast, low-cost, built-in USD pricing; `-low` thinks least and costs least |
| **Gemini 4 family** (`gemini-4-*`, `vertex/gemini-4-*`) | Conversation model & complex tasks | Built-in USD pricing; strong planning and review |
| **Claude / GPT / OpenRouter** | Conversation or implementation | Full SSE streaming; Anthropic enables prompt caching automatically |
| **Ollama (local)** | Simple, well-tested local tasks | Set `OLLAMA_CONTEXT_LENGTH=32768` above `--fold-budget` (e.g. `16000`) |

## Streaming & caching

Surface conversations stream incremental text deltas over SSE (`GET /api/session/stream`) on **Gemini**, **Vertex AI**, **Anthropic**, **OpenAI**, **OpenRouter**, and **ChatGPT**.

- **Vertex AI explicit context caching:** Enabled by default via `cachedContents` for the stable prompt prefix and tools. Disable with `BLYTE_VERTEX_EXPLICIT_CACHE=0`; tune lifetime with `BLYTE_VERTEX_CACHE_TTL_SECS` (default `1800` s). ADC tokens cache for 45 minutes with background refresh.
- **Gemini thought summaries:** Off by default to minimize latency; enable with `BLYTE_GEMINI_THOUGHT_SUMMARIES=1`.
- **Anthropic prompt caching:** Automatic cache breakpoints on tool definitions and the latest message.
- **ChatGPT OAuth:** Reads `~/.codex/auth.json` without rewriting tokens; stops immediately with reset time on plan quota exhaustion.

## Non-LLM health checks & re-authentication

`blyte` validates provider credentials deterministically with **zero LLM calls** (default 8 s timeout):

- **Vertex AI:** Runs `gcloud auth application-default print-access-token` and checks `GOOGLE_CLOUD_PROJECT` / `CLOUDSDK_CORE_PROJECT`.
- **ChatGPT:** Checks `~/.codex/auth.json` presence and expiry.
- **API-key & local providers:** Verifies required keys or local endpoints are configured.

In the surface, `GET /api/health/provider` evaluates surface + dispatch providers and custom `[[surface.auth_checks]]` (cached 60 s; `?force=1` or **Re-check** refreshes). Expired sessions show a banner with the recovery command and a one-click **Re-authenticate** button (`POST /api/health/provider/reauth`). See [CLI reference — Custom CLI auth checks](reference/cli.md#custom-cli-auth-checks-surfaceauth_checks).

## Retries, timeouts, and quotas

| Condition | Behavior |
|---|---|
| Burst 429, 5xx, dropped connection | Retried 6× with backoff (`2, 4, 8, 16, 32, 60` s), bounded by `--max-seconds` |
| Streamed Gemini silence / total | Fails after `BLYTE_MODEL_IDLE_TIMEOUT_SECS` (`300` s) idle or `BLYTE_MODEL_TIMEOUT_SECS` (`1800` s) total |
| Non-streamed / other providers | Whole-call HTTP timeout `BLYTE_MODEL_TIMEOUT_SECS` (`180` s; read timeout 30 s shorter, min 30 s) |
| Auth failure or exhausted quota | Never retried; exits immediately with reset time or recovery command |

## USD cost tracking

Token counts are reported for every provider. Built-in list pricing (accounting for discounted cache hits) computes `cost_usd` and enforces `--max-cost` for **Gemini 3.8 Flash** and the **Gemini 4** family (`gemini-4-hydrogen`, `gemini-4-neon`, `gemini-4-argon`, `gemini-4-carbon`, including `vertex/`). For other models, `cost_usd` is `null` and `--max-cost` is refused rather than silently ignored.
