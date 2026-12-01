# AutoBees

**An autonomous trading engine on Binance USDⓈ-M perpetuals, where a single model makes every trading decision and code owns everything that could cost money if the model were wrong.**

AutoBees runs the "Queen" — a single LLM-based decision maker that opens, sizes, and manages positions on Binance. The engine is built in Rust with embedded Python (via PyO3) for local perception models, and exposes a control surface via HTTP for monitoring and operator intervention.

## Quick Start

### Prerequisites

- **Docker** and **Docker Compose** (v2+)
- **Binance API credentials** (for live mode only)

### Paper Mode (Default)

```bash
git clone [https://github.com/neothesdony/autobee.git](https://github.com/neothesdony/autobee.git)
cd autobees
cp .env.example .env
docker compose up -d --build
```

Open http://localhost/ to see the dashboard. The engine runs in paper mode by default — no real money is traded.

### Live Mode

Live mode requires explicit acknowledgment and real Binance credentials. See [DEPLOYMENT.md](DEPLOYMENT.md#live-mode) for the complete procedure.

```bash
# In .env, set:
MODE=live
DRY_RUN=false
LIVE_ACK=I-ACCEPT-REAL-MONEY-RISK
AGENT_LIVE_ACK=QUEEN-OWNS-THE-DECISION
QUEEN_BINANCE_API_KEY=your_api_key
QUEEN_BINANCE_API_SECRET=your_api_secret
# Optional: for self-generated Ed25519/RSA keys
# QUEEN_BINANCE_API_KEY_TYPE=ed25519
# QUEEN_BINANCE_PRIVATE_KEY_PATH=/keys/private_key.pem

docker compose up -d --build
```

## Architecture Overview

```
┌─────────────────────────────────────────────────────────────────┐
│                        AutoBees Engine                          │
├─────────────────────────────────────────────────────────────────┤
│  ┌──────────────┐  ┌──────────────┐  ┌──────────────────────┐  │
│  │   Queen      │  │   Guard      │  │   Evolution          │  │
│  │   (Decision) │  │   (Exits)    │  │   (Playbook A/B)     │  │
│  └──────┬───────┘  └──────┬───────┘  └──────────┬───────────┘  │
│         │                 │                     │              │
│         ▼                 ▼                     ▼              │
│  ┌──────────────────────────────────────────────────────────┐  │
│  │                    Agent Runtime                         │  │
│  │  ┌─────────┐ ┌──────────┐ ┌──────────┐ ┌────────────┐   │  │
│  │  │Perception│ │Execution │ │Reconciler│ │   Memory   │   │  │
│  │  │   Gate   │ │  Engine  │ │          │ │  (SQLite)  │   │  │
│  │  └─────────┘ └──────────┘ └──────────┘ └────────────┘   │  │
│  └──────────────────────────────────────────────────────────┘  │
│         │                 │                     │              │
│         ▼                 ▼                     ▼              │
│  ┌──────────────┐  ┌──────────────┐  ┌──────────────────────┐  │
│  │   Binance    │  │   Market     │  │   Archive / Logs     │  │
│  │   Venue      │  │   Data       │  │   (JSONL + Files)    │  │
│  └──────────────┘  └──────────────┘  └──────────────────────┘  │
└─────────────────────────────────────────────────────────────────┘
                              │
                              ▼
                    ┌──────────────────┐
                    │   HTTP API       │
                    │  (Dashboard,     │
                    │   Control, SSE)  │
                    └──────────────────┘
```

### Dashboard

![AutoBees Dashboard](Screenshot.png)

*The AutoBees dashboard showing equity, positions, perception gate results, and real-time event stream.*

### Core Components

| Component | Responsibility |
|-----------|----------------|
| **Queen** | Single LLM that makes every trading decision (open, add, trim, close, hold) |
| **Guard** | Code-owned exit authority: enforces stops, take-profits, stale marks protection |
| **Perception Gate** | Filters opportunities before the Queen sees them; uses local models (Laya) |
| **Execution Engine** | Validates, builds orders, applies fills — identical logic for paper and live |
| **Reconciler** | Brings local book into agreement with venue; live mode refuses new risk until reconciled |
| **Evolution Engine** | Proposes playbook versions, runs shadow replays, promotes when they beat active |
| **Memory** | Persistent SQLite store for ledger, journal, theses, calibration, playbooks |

## Key Concepts

### Modes

- **Paper**: Simulated fills using venue fee/slippage config. No venue calls. Ledger persists to SQLite.
- **Live**: Real orders on Binance. Requires `LIVE_ACK` and `AGENT_LIVE_ACK` env vars. Venue is the source of truth.

### The Queen's Decision Cycle

1. **Trigger Check** — Candle close, ATR move, stop proximity, funding flip, news, or review timer
2. **Perception Gate** — Local model judges direction on watched coins; `HOLD` if no edge confirmed
3. **Deep Think** — Queen receives context pack (playbook, lessons, theses, calibration, journal, cards) and decides
4. **Validation** — Schema check → physical validation (margin, leverage, stops) → floor veto
5. **Execution** — Orders placed, fills applied, theses recorded, journal written
6. **Guard Tick** — Independent loop: closes stop-breached positions, enforces take-profits, checks stale marks

### Playbooks

Versioned process documents the Queen follows. Structure:
```markdown
## edge_thesis
## risk_model
## selection
## invalidation
## tool_preferences
```

The active playbook is immutable. The Queen proposes candidates → shadow replay (A/B on same marks) → two-dimensional promotion gate (expectancy + drawdown) → owner approval → activation.

### Perception Gate

A local model (Laya by default) answers: "Will the close be above the mark over the next 60 minutes?" for each watched coin.

- **Dual-encoding confirm**: Veto only if both `["opportunity","no_edge"]` and `["no_edge","opportunity"]` return `no_edge` ≥ threshold
- **Structured state**: Built internally with `BTreeMap` + `serde_json` for stable encoding (ADR-0007)
- **Deterministic test adapter**: Uses arithmetic from ADR-0007 for CI without LLM calls

## Documentation

| Document | Purpose |
|----------|---------|
| [CONFIGURATION.md](CONFIGURATION.md) | All environment variables, defaults, and validation rules |
| [DEPLOYMENT.md](DEPLOYMENT.md) | Docker, live mode, backup, monitoring, scaling |
| [ARCHITECTURE.md](ARCHITECTURE.md) | Module structure, traits, ADR compliance, data flows |
| [API.md](API.md) | HTTP endpoints: snapshot, SSE events, control surface |
| [DEVELOPMENT.md](DEVELOPMENT.md) | Building, testing, code style, adding providers |
| [PLAYBOOK.md](PLAYBOOK.md) | Playbook format, evolution, review, promotion gates |
| [GLOSSARY.md](GLOSSARY.md) | Canonical terminology (Position, Ledger, Adoption, etc.) |

## Configuration Highlights

| Variable | Default | Description |
|----------|---------|-------------|
| `MODE` | `paper` | `paper` or `live` |
| `AGENT_ENABLED` | `true` | Master kill switch |
| `AGENT_PROVIDER` | `laya` | Perception: `laya`, `typesafe`, `lmstudio`, `other` |
| `AGENT_DEEP_PROVIDER` | `ollama` | Queen's deep model provider |
| `AGENT_DEEP_MODEL` | `deepseek-v4.1-flash` | Model name for deep decisions |
| `AGENT_DAILY_USD_CAP` | `2` | Max USD spend on model calls per day |
| `AGENT_MAX_POSITIONS` | `10` | Concurrent position limit |
| `AGENT_WATCHLIST` | `BTCUSDT,ETHUSDT` | Symbols to sense (USDT perpetuals only) |
| `AGENT_PERCEPTION_GATE` | `0.5` | Probability threshold for perception veto |
| `n/a` | n/a | Removed vegaml dependency |
| `n/a` | n/a | Removed vegaml dependency |

See [CONFIGURATION.md](CONFIGURATION.md) for the complete list (100+ variables).

## Control Surface

The engine exposes a protected HTTP API (Bearer token via `CONTROL_TOKEN`):

| Endpoint | Method | Purpose |
|----------|--------|---------|
| `/health` | GET | Liveness probe |
| `/snapshot` | GET | Current board: equity, positions, marks, gate/veto summaries |
| `/events` | GET (SSE) | Real-time event stream: decisions, fills, guard actions, playbook changes |
| `/control/pause` | POST | Pause new decisions (positions keep protection) |
| `/control/resume` | POST | Resume |
| `/control/flatten` | POST | Pause + request position closure |
| `/control/playbook/approve` | POST | Activate a candidate playbook version |
| `/control/playbook/reject` | POST | Reject a candidate with reason |

## Development

```bash
# Build (uses 2 cores by default; override with CARGO_BUILD_JOBS)
cargo build --release

# Test
cargo test --lib          # Unit + integration tests
cargo test --lib agent::loop  # Specific module

# Run locally (needs .env with MODE=paper)
cargo run --release

# Format
cargo fmt --all

# Lint
cargo clippy --all-targets --all-features -- -D warnings
```

### Adding a Perception Provider

1. Implement `Judge` trait in `src/agent/perception.rs`
2. Add case in `runtime::build_judge()`
3. Add config vars in `src/config.rs`
4. Add Docker env vars in `docker-compose.yml`

### Adding a Deep Model Provider

1. Ensure OpenAI-compatible `/chat/completions` endpoint
2. Set `AGENT_DEEP_PROVIDER` and `AGENT_DEEP_API_BASE`
3. For custom auth, extend `HttpChat` in `src/agent/brain.rs`

## Safety & Guarantees

- **Code owns exits**: Guard closes stop-breached positions without Queen involvement
- **Live refuses new risk until reconciled**: Reconciler must verify venue book before any open/add
- **Paper mirrors live**: Identical execution engine (`PaperExecutionEngine`) for shadow replay (ADR-0006)
- **Queen never senses market**: Perception is separate; Queen receives structured cards only
- **No concentration**: Every sensed coin gets a recommendation card; omitting one = refused
- **Stop is absolute price**: Long stop below mark, short stop above; code enforces
- **Leverage = margin, not risk**: Ceiling 20x live, paper models same rule
- **Daily spend cap**: Token pricing via `AGENT_USD_PER_MTOK_IN/OUT`; unpriced = warning, not silent pass

## Monitoring

- **Dashboard**: http://localhost/ (served by Caddy via `web` service)
- **Health**: `GET /health` → `ok`
- **Metrics**: `GET /snapshot` → JSON board state
- **Events**: `GET /events` (SSE) → real-time stream
- **Logs**: `docker compose logs -f engine` (structured JSON, 20MB/5 files rotation)
- **Archive**: `/data/autobees.sqlite` + `/data/*.jsonl` for runs, market, traces

## License

MIT. See [LICENSE](LICENSE) if present.

# Support me
**Bitcoin (BTC) on Bitcoin network**

<img src="donate-btc.png" alt="Bitcoin donation QR code" width="160">

Address: `bc1qdfpzym9pw5m7lk9tse2hkh5dy30jsyapmttz9x`
