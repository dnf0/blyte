# Run reports

`--report path.json` writes one JSON object on every headless run exit (including early setup errors). Every key is always present except optional research keys (`quote_problems`, `claim_check`, `claim_check_skipped`) and per-turn `failed_attempts`. `schema_version` (`1`) only bumps on breaking changes.

## Example

```json
{
  "schema_version": 1, "harness_build": "933da30", "outcome": "verified", "error": null,
  "model_requested": "gemini-3.8-flash-high", "model_id": "gemini/gemini-3.8-flash", "effort": "high",
  "context": "folded", "gated": true, "gate_source": "user",
  "container": null, "container_workdir": "/workspace",
  "sandboxed": true, "sandbox": "seatbelt", "network": "on",
  "allow_read": [], "pass_env": [], "withheld_env": ["GITHUB_TOKEN", "SSH_AUTH_SOCK"],
  "duration_seconds": 186.4, "turns": 38, "empty_turns": 0, "tool_calls": 51,
  "gate_attempts": 1, "rollbacks": 0, "provider_retries": 0,
  "cost_usd": 0.4566, "max_cost_usd": null, "cost_capped": false, "fold_budget": null,
  "usage": { "input": 3120455, "cached": 2811020, "output": 18011, "thinking": 40210 },
  "turn_usage": [{ "turn": 1, "input": 14210, "cached": 0, "output": 312, "thinking": 540 }],
  "gate_ms": [41230], "gate_turns": [38], "gate_failures": [],
  "tool_counts": { "bash": 22, "read": 17, "edit": 9, "grep": 3 },
  "model_seconds": 121.7, "tools_seconds": 20.1, "gate_seconds": 41.2,
  "final_message": "Changed parse() to return Err(ParseError::Empty). Deviations: none."
}
```

## Field reference

| Group | Field | Meaning |
|---|---|---|
| **Run** | `harness_build`, `outcome`, `error` | Build SHA; `verified`, `finished`, `budget_exhausted`, `gate_failed`, `blocked`, or `error`; message or `null` |
| **Run** | `model_requested`, `model_id`, `effort` | Requested `--model`, resolved provider model ID, thinking effort or `null` |
| **Run** | `context`, `gated`, `gate_source` | `folded` or `conversational`; gate active; `user` or `none` |
| **Run** | `duration_seconds`, `final_message` | Total wall-clock seconds and model's final report text |
| **Work** | `turns`, `empty_turns`, `tool_calls`, `tool_counts` | Model calls, empty replies, total & per-tool counts |
| **Work** | `gate_attempts`, `gate_ms`, `gate_turns`, `gate_failures`, `gate_wait_ms` | Gate runs, duration/turn/trimmed output per attempt, and slot wait ms |
| **Work** | `rollbacks`, `provider_retries` | Tree resets after failed gates; transient provider retries waited out |
| **Work** | `truncated_turns`, `big_read_turns` | Output-token-truncated turns; turns whose tool output exceeded half the fold budget |
| **Work** | `read_loop`, `peak_read_repeats`, `fold_thrash`, `stalled` | Loop/stall stop flags and peak repeated read-only calls between edits |
| **Work** | `gate_left_out`, `brief_missing` | Dispatch: left-out `blyte.toml` gate steps. Research (`.wt/<id>.start.json`): missing brief sections |
| **Cost** | `usage`, `turn_usage` | Aggregate and per-turn tokens (`input`, `cached`, `output`, `thinking`), plus per-turn `prompt_messages`, `appended`, `new_chars`, `model_ms`, `tools_ms`, `first_data_ms`, `max_gap_ms` |
| **Cost** | `cost_usd`, `max_cost_usd`, `cost_capped`, `fold_budget` | List-price USD (`null` if unknown), `--max-cost` cap/stop flag, `--fold-budget` override |
| **Cost** | `model_seconds`, `tools_seconds`, `gate_seconds` | Time breakdown (remainder is harness startup/overhead) |
| **Security** | `sandboxed`, `sandbox`, `network` | Host sandbox active; `seatbelt`, `landlock`, `landlock-offline`, `container`, or `off`; `on`/`off` |
| **Security** | `allow_read`, `pass_env`, `withheld_env` | Granted read dirs, passed env names, withheld env names (never values) |
| **Security** | `container`, `container_workdir` | Container ID and workdir when using `--container` |

## Querying with `jq`

```bash
jq '{outcome, turns, cost_usd, model_s: .model_seconds, gate_s: .gate_seconds}' run.json
```
