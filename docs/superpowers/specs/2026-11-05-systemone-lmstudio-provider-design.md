# System One over LM Studio — provider option — Design

**Status:** awaiting approval
**Date:** 2026-11-05
**Trigger:** the owner runs a System One–compatible endpoint inside LM Studio at
`192.168.200.123:1234` and wants it selectable beside `laya`, without changing
any existing provider's behaviour.

## Intent

The perception judge is the only component that talks the TypeSafe System One
wire. `AGENT_PROVIDER` picks it: `laya` (local `laya-serve`), `typesafe`/`jev`
(hosted), `other` (any `/v1/systemone` endpoint), or `none`. The owner wants a
fourth, first-class choice for the LM Studio box, so switching judges is one
env line and the host, model and timeout that box needs are carried together
rather than spelled out through the generic `other` escape hatch.

## What the endpoint does today (evidence, 2026-11-05)

| Probe | Result |
|---|---|
| `GET /v1/models` | `laya-beebots-futures`, `qwen3.5-4b-uncensored-hauhaucs-aggressive`, `jev-style-qwen3.5-2b-decision`, `text-embedding-nomic-embed-text-v1.5` |
| `POST /v1/systemone`, model `laya-beebots-futures`, noul | `{"type":"noul","noul":0.944007538066971}` |
| `POST /v1/systemone`, model `laya-beebots-futures`, choice | `opportunity 0.999923776`, `confidence 0.999847552` |
| `POST /v1/systemone`, model `jev-style-qwen3.5-2b-decision` | `invalidModelIdentifier` — only the laya model answers the System One route |
| `POST /v1/systemone`, 2.3 KB state | 200, `noul 0.39267534` |

The wire matches what `HttpJudge` already sends, so **no judge code changes**.
`typesafe-sdk` is built with `default-features = false` (`Cargo.toml`), so request
bodies are uncompressed; there is no zstd body the endpoint must accept.

## Goals

1. `AGENT_PROVIDER=lmstudio` builds the same `HttpJudge`, from its own config
   block, and is documented as a fourth selectable provider. Alias
   `systemone-lmstudio` accepted.
2. `LMSTUDIO_BASE_URL` (default `http://127.0.0.1:1234`), `LMSTUDIO_MODEL`
   (default `laya-beebots-futures`), `LMSTUDIO_TIMEOUT_MS` (default `10000`), and
   optional `LMSTUDIO_API_KEY`.
3. `.env` and `.env.example` carry `LMSTUDIO_BASE_URL=http://192.168.200.123:1234`
   so this deployment is one-line switchable; the source keeps a portable
   default.
4. Config parsing is covered by hermetic tests: defaults, overrides, an invalid
   timeout, and an unknown `AGENT_PROVIDER` still yielding no judge.

## Non-goals

- Pointing the Queen's brain (`AGENT_DEEP_PROVIDER`) at LM Studio. That slot is
  OpenAI `/chat/completions`; it already works through `other`, and a
  `deep_preset("lmstudio")` entry is not part of this change.
- A chat-completions-to-System-One adapter. The box answers the real wire, so
  writing one would be dead code.
- Changing `laya`, `typesafe`, `jev`, `other`, or `none` behaviour, defaults, or
  timeouts.
- Hardcoding `192.168.200.123` in `src/`. The address is deployment, and `.env`
  is where this repo already keeps deployment addresses (`LAYA_BASE_URL`).

## Approaches considered

1. **Named provider with its own env block — chosen.** ~40 lines in `config.rs`
   and `runtime.rs`, docs, tests. Model and timeout are distinct from laya's,
   which matters: the box refuses every model but `laya-beebots-futures`, and a
   2–4 B model needs more than the 2 s generic default.
2. `lmstudio` as a preset inside the `other` arm (default base URL only).
   Fewer env vars, but the option is invisible in the provider match and keeps
   the generic `default` model and 2 s timeout.
3. Document `AGENT_PROVIDER=other` with the base URL. Works today, no code — but
   the owner asked for a switchable option, and this gives no defaults and no
   guard rails.

## Decisions

- Provider name `lmstudio`; alias `systemone-lmstudio`.
- Code default host `http://127.0.0.1:1234`, deployment host in `.env`.
- Default model `laya-beebots-futures`; default timeout `10_000 ms`.
- `AGENT_PROVIDER` stays `laya` by default. Nothing switches silently.
- Missing key falls back to the SDK's harmless `local` placeholder, exactly as
  `laya` does; the endpoint did not check auth in the probe.

## Left to the builder

- The exact `match` arm placement and whether the alias is `"lmstudio" |
  "systemone-lmstudio"` or `"lmstudio" | "lm-studio"`.
- Whether the timeout test lives in `src/config.rs` unit tests (pure parse) or
  `tests/` (env-mutating), following the existing split: `parse_or` failures are
  unit-testable only through `from_env`.
- Wording of the `.env.example` comment block, kept parallel to the `laya` lines.
