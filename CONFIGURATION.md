# Configuration Reference

AutoBees is configured entirely through environment variables. This document lists every variable, its default, validation rules, and purpose.

## Quick Reference by Category

### Engine Mode
| Variable | Default | Required | Description |
|----------|---------|----------|-------------|
| `MODE` | `paper` | No | `paper` or `live` |
| `DRY_RUN` | `true` | No | Must be `false` when `MODE=live` |
| `AGENT_ENABLED` | `true` | No | Master kill switch; `false` runs dashboard only |

### Live Mode Acknowledgments (Required when `MODE=live`)
| Variable | Default | Required | Description |
|----------|---------|----------|-------------|
| `LIVE_ACK` | — | **Yes** | Must equal `I-ACCEPT-REAL-MONEY-RISK` |
| `AGENT_LIVE_ACK` | — | **Yes** | Must equal `QUEEN-OWNS-THE-DECISION` |

### Binance Credentials (Required for live)
| Variable | Default | Required | Description |
|----------|---------|----------|-------------|
| `QUEEN_BINANCE_API_KEY` | — | Live only | API key (HMAC or self-generated) |
| `QUEEN_BINANCE_API_SECRET` | — | Live only | HMAC secret or PEM private key |
| `QUEEN_BINANCE_API_KEY_TYPE` | `Auto` | No | `hmac`, `ed25519`, `rsa`, `auto` |
| `QUEEN_BINANCE_PRIVATE_KEY_PATH` | — | No | Path to PEM file (takes precedence over secret) |
| `BINANCE_DEMO_API_BASE` | — | No | Demo venue base URL (e.g., `https://demo-fapi.binance.com`) |

### Exchange & Market
| Variable | Default | Description |
|----------|---------|-------------|
| `EXCHANGE` | `binance` | Only Binance supported |
| `MARGIN_MODE` | `isolated` | Only `isolated` supported (v1) |
| `BINANCE_RPS` | `20` | Shared rate limit (requests/sec) for market + executor |

### Deep Model (Queen's Brain)
| Variable | Default | Description |
|----------|---------|-------------|
| `AGENT_DEEP_PROVIDER` | `ollama` | Provider name: `ollama`, `openrouter`, `ollama-cloud`, `opencode`, `lmstudio`, `other` |
| `AGENT_DEEP_MODEL` | `deepseek-v4.1-flash` | Model identifier |
| `AGENT_DEEP_API_BASE` | Preset by provider | Base URL (auto-set for known providers) |
| `AGENT_DEEP_API_KEY` | — | API key if required |
| `AGENT_DEEP_TEMPERATURE` | `0.2` | Sampling temperature (0.0–2.0) |
| `REASONING_EFFORT` | (provider default) | `none`, `low`, `medium`, `high`, or blank |
| `AGENT_DEEP_TIMEOUT_MS` | `45000` | Per-call timeout |
| `AGENT_MAX_OUTPUT_TOKENS` | `2048` | Cap on response tokens (0 = provider default) |
| `AGENT_MAX_STEPS` | `10` | Max tool-call steps per decision |
| `AGENT_CONTEXT_TOKENS` | `4000` | Memory pack budget |
| `AGENT_REQUEST_TOKENS` | `8000` | Total request budget |
| `AGENT_TRACE` | `false` | Log full prompts/responses to archive |

### Perception Gate (Local Model)
| Variable | Default | Description |
|----------|---------|-------------|
| `AGENT_PROVIDER` | `laya` | Perception: `laya`, `typesafe`, `jev`, `lmstudio`, `nemotron`, `nvidia`, `other` |
| `AGENT_PERCEPTION_GATE` | `0.5` | Probability threshold for `no_edge` veto (0–1) |
| `AGENT_PERCEPTION_COINS` | `6` | Coins sensed per cycle |
| `AGENT_PERCEPTION_HEADLINES` | `12` | Headline titles in perception state |
| `AGENT_PERCEPTION_V2` | `false` | Use 2-way direction question with order-check |

#### Vegaml (Embedded, Default)
| Variable | Default | Description |
|----------|---------|-------------|

#### Vegaml Continuous Learning
| Variable | Default | Description |
|----------|---------|-------------|

#### Vegaml Teacher Escalation
| Variable | Default | Description |
|----------|---------|-------------|

#### Vegaml Escalation Thresholds
| Variable | Default | Description |
|----------|---------|-------------|

#### Laya (HTTP)
| Variable | Default | Description |
|----------|---------|-------------|
| `LAYA_BASE_URL` | `http://127.0.0.1:8000` | Laya server URL |
| `LAYA_MODEL` | `laya-beebots-futures` | Model name |
| `LAYA_TIMEOUT_MS` | `2000` | Request timeout |

#### Typesafe / JEV (HTTP)
| Variable | Default | Description |
|----------|---------|-------------|
| `TYPESAFE_API_KEY` | — | API key (also reads `LAYA_API_KEY`) |
| `TYPESAFE_API_BASE` | `https://api.typesafe.ai` | API base |
| `JEV_MODEL` | `jev-latest` | Model name |
| `JEV_TIMEOUT_MS` | `2000` | Request timeout |

#### LM Studio (System One)
| Variable | Default | Description |
|----------|---------|-------------|
| `LMSTUDIO_BASE_URL` | `http://127.0.0.1:1234` | Server URL |
| `LMSTUDIO_MODEL` | `laya-beebots-futures` | Model name |
| `LMSTUDIO_TIMEOUT_MS` | `10000` | Request timeout |
| `LMSTUDIO_API_KEY` | — | Bearer token (blank = `local` placeholder) |

#### Nemotron / NVIDIA (hosted Decision model)
| Variable | Default | Description |
|----------|---------|-------------|
| `NEMOTRON_API_KEY` | — | Bearer token from build.nvidia.com (also reads `NVIDIA_API_KEY`) |
| `NEMOTRON_BASE_URL` | `https://integrate.api.nvidia.com` | API base (SDK appends `/v1/systemone`) |
| `NEMOTRON_MODEL` | `nvidia/nemotron-3.5-decision-8b` | Model selector |
| `NEMOTRON_TIMEOUT_MS` | `10000` | Request timeout |

#### Custom Provider (HTTP)
| Variable | Default | Description |
|----------|---------|-------------|
| `AGENT_PROVIDER_BASE_URL` | — | Base URL for `/v1/chat/completions` |
| `AGENT_PROVIDER_API_KEY` | — | Bearer token |
| `AGENT_PROVIDER_MODEL` | — | Model name |
| `AGENT_PROVIDER_TIMEOUT_MS` | `2000` | Request timeout |

### Risk & Position Management
| Variable | Default | Description |
|----------|---------|-------------|
| `AGENT_DAILY_USD_CAP` | `2` | Max USD spend on model calls/day |
| `AGENT_USD_PER_MTOK_IN` | `0.15` | Input token price (USD/million) |
| `AGENT_USD_PER_MTOK_OUT` | `0.60` | Output token price (USD/million) |
| `AGENT_MAX_POSITIONS` | `10` | Concurrent position limit |
| `AGENT_CORRELATION_CAP` | `true` | Refuse open if 30d correlation ≥ 0.7 |
| `AGENT_SHORT_FADE_VETO` | `true` | Refuse short fading rising 15m trend (RSI≥70 + EMA20 rising) |
| `AGENT_COST_RATIO_MAX` | `0.35` | Max round-trip cost / distance-to-stop |
| `AGENT_TAKER_BPS` | `5.0` | Taker fee per side (basis points) |
| `AGENT_SLIP_BPS` | `2.0` | Assumed slippage per side (bps) |
| `AGENT_FUNDING_BPS` | `1.0` | Funding accrued over hold (bps) |
| `AGENT_MIN_PROFIT_R` | `0.0` | Floor for discretionary close (R multiples, 0 = off) |
| `AGENT_QUEEN_CLOSE` | `true` | Allow Queen to close/trim (false = stop/target only) |

### Protection & Stops
| Variable | Default | Description |
|----------|---------|-------------|
| `AGENT_PROTECTION_MAX_MARK_AGE_SECS` | `120` | Refuse protection change if mark older |
| `AGENT_ALLOW_PROTECTION_WIDEN` | `false` | Owner bypass for never-widen rule (journaled) |
| `AGENT_PROTECT_MIN_ATR` | `0.0` | Distance floor for protection move (ATR(5m), 0 = off) |
| `AGENT_PROTECT_MIN_PCT` | `0.0` | Distance floor backstop (% of mark, 0 = off) |
| `AGENT_STALE_BARS` | `8` | Hours before profit floor stops applying (0 = no escape) |
| `AGENT_ENFORCE_TAKE_PROFIT` | `false` | Guard enforces take-profit (off = Queen owns exit) |

### Triggers & Scheduling
| Variable | Default | Description |
|----------|---------|-------------|
| `AGENT_TRIGGER_CANDLE` | `15m` | Candle timeframe for trigger check |
| `AGENT_TICK_SECS` | `10` | Scheduler tick interval |
| `AGENT_MOVE_ATR` | `1.0` | ATR multiplier for move trigger |
| `AGENT_STOP_PROXIMITY_ATR` | `0.3` | ATR multiplier for stop-proximity trigger |
| `AGENT_RECONCILE_SECS` | `300` | Live: venue reconciliation interval |
| `AGENT_REVIEW_MIN` | `60` | Playbook review cadence (minutes) |

### Playbook & Evolution
| Variable | Default | Description |
|----------|---------|-------------|
| `AGENT_EVOLVE_TRADES` | `50` | Trades per forward window |
| `AGENT_EVOLVE_MIN_TRADES` | `10` | Min trades before candidate can promote |
| `AGENT_SHADOW_TRADES` | `25` | Shadow window length (trades) |
| `AGENT_SUPERSEDE_BRIER` | `0.35` | Brier degradation threshold for supersedure |
| `AGENT_SUPERSEDE_MIN_SAMPLES` | `5` | Min samples for supersedure check |
| `AGENT_PLAYBOOK_AUTO_APPROVE` | `true` | Activate Queen proposals immediately (bypass shadow) |
| `AGENT_PLAYBOOK_REVIEW` | `true` | Analyze proposals against tape before decision |
| `AGENT_PLAYBOOK_REVIEW_COINS` | `10` | Coins on review tape |
| `AGENT_PLAYBOOK_REVIEW_DEADLINE_MS` | `60000` | Review timeout |
| `PLAYBOOK_EXPORT_DIR` | `/playbooks` | Directory for approved playbook exports |

### Watchlist & Universe
| Variable | Default | Description |
|----------|---------|-------------|
| `AGENT_WATCHLIST` | `BTCUSDT,ETHUSDT` | Comma-separated symbols (USDT perpetuals only) |
| `AGENT_WATCHLIST_AUTO` | `false` | Auto-fill from 24h volume |
| `AGENT_WATCHLIST_MAX` | `0` | Cap on watchlist size (0 = no cap) |
| `AGENT_UNIVERSE_MAX` | `0` | Cap on automatic universe (0 = no cap) |

### Paper Simulation
| Variable | Default | Description |
|----------|---------|-------------|
| `SIM_FEE_BPS` | `4` | Paper fee per side (bps) |
| `SIM_SLIP_BPS` | `2` | Paper slippage per side (bps) |

### Archive & Logging
| Variable | Default | Description |
|----------|---------|-------------|
| `ARCHIVE_MARKET` | `true` | Archive market snapshots |
| `ARCHIVE_RETENTION_DAYS` | `365` | Archive retention |
| `AUTOBEES_LOG_DIR` | `data/logs` | Log directory |
| `RUST_LOG` | `info` | Log filter (transport libraries floored at `warn`) |

### Database & Data
| Variable | Default | Description |
|----------|---------|-------------|
| `AUTOBEES_DB` | `data/autobees.sqlite` | SQLite path |
| `AUTOBEES_DATA_DIR` | `data` | Data root |
| `AUTOBEES_START_CASH` | `10000` | Starting equity (paper) |

### Alerts & Control
| Variable | Default | Description |
|----------|---------|-------------|
| `ALERT_WEBHOOK_URL` | — | Webhook for operational alerts |
| `ALERT_TELEGRAM_BOT_TOKEN` | — | Telegram bot token |
| `ALERT_TELEGRAM_CHAT_ID` | — | Telegram chat ID |
| `CONTROL_TOKEN` | — | Bearer token for control API (blank = disabled) |

### Adaptive Learning
| Variable | Default | Description |
|----------|---------|-------------|
| `ADAPTIVE_LEARNING_ENABLED` | `true` | Track override outcomes, adjust parameters |
| `ADAPTIVE_LEARNING_CYCLES_BETWEEN_ADJUSTMENTS` | `25` | Min cycles between adjustments |
| `ADAPTIVE_MIN_CYCLES_BEFORE_ADJUST` | `50` | Min cycles before any adjustment |
| `ADAPTIVE_OVERRIDE_WIN_RATE_TARGET` | `0.60` | Target win rate for overrides |
| `ADAPTIVE_ADMIT_WIN_RATE_TARGET` | `0.65` | Target win rate for admits |
| `ADAPTIVE_TRACK_OUTCOMES` | `true` | Track actual trade outcomes |

### Network & Docker
| Variable | Default | Description |
|----------|---------|-------------|
| `PORT` | `3000` | Engine HTTP port |
| `PUID` | `1000` | Host UID for data ownership |
| `PGID` | `1000` | Host GID for data ownership |
| `WEB_HTTP_PORT` | `80` | Web (Caddy) HTTP port |
| `WEB_HTTPS_PORT` | `443` | Web (Caddy) HTTPS port |
| `PUBLIC_DOMAIN` | `:80` | Domain for auto-HTTPS (blank = HTTP only) |

## Validation Rules

The config parser (`Config::from_env()`) enforces:

1. **Live mode requirements**:
   - `DRY_RUN` must be `false`
   - `LIVE_ACK` must equal `I-ACCEPT-REAL-MONEY-RISK`
   - `AGENT_LIVE_ACK` must equal `QUEEN-OWNS-THE-DECISION`
   - Binance credentials must be present

2. **Margin mode**: Only `isolated` accepted

3. **API base URLs**: Must be absolute `http://` or `https://` with a host; commented placeholders (`# https://...`) are rejected

4. **Temperature**: Must be in range `0.0..=2.0`

5. **Reasoning effort**: Must be one of `none`, `low`, `medium`, `high` (case-insensitive)

6. **Numeric bounds**: Clamped where noted (e.g., `AGENT_PAPER_WEIGHT` to `0.0..=1.0`)

7. **Watchlist**: Only USDT-quoted symbols retained; capped by `AGENT_WATCHLIST_MAX`

## .env Example

```bash
# Engine
MODE=paper
AGENT_ENABLED=true
DRY_RUN=true

# Deep model (Queen)
AGENT_DEEP_PROVIDER=ollama
AGENT_DEEP_MODEL=deepseek-v4.1-flash
AGENT_DEEP_API_BASE=http://host.docker.internal:11434/v1
AGENT_DEEP_TEMPERATURE=0.2
REASONING_EFFORT=low
AGENT_DAILY_USD_CAP=2
AGENT_USD_PER_MTOK_IN=0.15
AGENT_USD_PER_MTOK_OUT=0.60

# Perception (local)
AGENT_PROVIDER=laya

# Risk
AGENT_MAX_POSITIONS=10
AGENT_COST_RATIO_MAX=0.35
AGENT_TAKER_BPS=5.0
AGENT_SLIP_BPS=2.0
AGENT_MIN_PROFIT_R=0.5

# Watchlist
AGENT_WATCHLIST=BTCUSDT,ETHUSDT,SOLUSDT,AVAXUSDT
AGENT_WATCHLIST_AUTO=true
AGENT_WATCHLIST_MAX=20

# Paper sim
SIM_FEE_BPS=4
SIM_SLIP_BPS=2

# Archive & logs
ARCHIVE_MARKET=true
ARCHIVE_RETENTION_DAYS=365
AGENT_TRACE=false
RUST_LOG=info

# Control
CONTROL_TOKEN=your-secret-token-here

# Data
AUTOBEES_START_CASH=10000
AUTOBEES_DATA_DIR=/data
AUTOBEES_DB=/data/autobees.sqlite
```

## Provider Presets

`AGENT_DEEP_API_BASE` defaults by `AGENT_DEEP_PROVIDER`:

| Provider | Default Base URL |
|----------|------------------|
| `ollama` | `http://localhost:11434/v1` |
| `ollama-cloud` | `https://ollama.com/v1` |
| `openrouter` | `https://openrouter.ai/api/v1` |
| `opencode` / `opencode-go` | `https://opencode.ai/zen/go/v1` |
| (other) | `http://localhost:11434/v1` |

Override with `AGENT_DEEP_API_BASE` if needed.

## Runtime Overrides

Some config values can be changed at runtime via the control surface or by editing the database directly (playbook parameters, gate numbers). Core engine config (mode, credentials, model endpoints) requires restart.