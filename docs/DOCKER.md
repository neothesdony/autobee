# Docker deployment

autobees ships as three containers, mirroring the beebots layout but built for
the Rust engine:

| Service | Image | Role |
|---|---|---|
| `engine` | `autobees-engine:local` | the Rust binary; HTTP/SSE on `:3000`; SQLite in `/data` |
| `web` | `autobees-web:local` | Caddy: serves the React dashboard, proxies `/health`, `/snapshot`, `/events` |
| `backup` | `autobees-backup:local` | nightly consistent SQLite `.backup` into `/data/backups`, 7-day retention |

## Quick start

```sh
cp .env.example .env      # edit the model keys you actually use
docker compose up -d --build
```

Open `http://<server-ip>/` (or `http://<server-ip>:${WEB_HTTP_PORT}/`).

Paper is the default: `DRY_RUN=true`, `MODE=paper`, no API keys needed.

```sh
docker compose logs -f engine     # the Queen's boot + cycles
docker compose ps                 # engine health, web, backup
docker compose down               # stop; ./data survives
```

## Configuration and precedence

Every knob in `.env.example` is also set in `docker-compose.yml`, with the
same value. A container therefore starts correctly **with or without** a
`.env` file — the file is an override, not a requirement.

Compose resolves the engine's environment in this order:

1. the `environment:` block in `docker-compose.yml`
2. `env_file: .env` (optional — the file may be absent)
3. the image's own `ENV` (the Dockerfile sets `RUST_LOG=info`)

So a value in `.env` still wins over the compose default, and a host with no
`.env` still gets a working configuration. The two places the defaults
intentionally differ from a bare `cargo run` are `LAYA_BASE_URL` (a container
reaches the host through `host.docker.internal`, not `127.0.0.1`) and
`AGENT_ENABLED` (the code default is off, so the engine boots and exits
without a container asking for it).

**The daily spend cap needs priced tokens.** `AGENT_USD_PER_MTOK_IN` and
`AGENT_USD_PER_MTOK_OUT` default to `0.15` and `0.60` in both the compose
file and the template, so the cap is enforced out of the box. A side left at
`0` means "price unknown", and an unpriced cap cannot trip — the engine
warns at boot and the dashboard shows "unpriced" rather than a false `$0`.
Set both to your provider's actual rates to change the cap's meaning.

## Ports

`80`/`443` are configurable because another service may already own them
(for example a running beebots install):

```sh
WEB_HTTP_PORT=18080 WEB_HTTPS_PORT=18443 docker compose up -d
```

Set `PUBLIC_DOMAIN` to a domain that points at the host for automatic HTTPS;
leave it blank for plain HTTP.

## Model wiring

Two independent choices.

**Perception** (`AGENT_PROVIDER`) speaks `/v1/systemone`:

| Value | Endpoint | Key |
|---|---|---|
| `laya` (default) | `LAYA_BASE_URL` (default `127.0.0.1:8000`; Docker `host.docker.internal:8000`) | none |
| `jev` / `typesafe` | `TYPESAFE_API_BASE` | `TYPESAFE_API_KEY` |
| `other` | `AGENT_PROVIDER_BASE_URL` | `AGENT_PROVIDER_API_KEY` (optional) |
| `none` | — | fail-closed empty scan |

**Deep brain** (`AGENT_DEEP_PROVIDER`) speaks OpenAI-compatible `/chat/completions`:

| Value | Preset base URL |
|---|---|
| `ollama` / `local` | `http://localhost:11434/v1` (Docker: set `AGENT_DEEP_API_BASE=http://host.docker.internal:11434/v1`) |
| `ollama-cloud` | `https://ollama.com/v1` |
| `openrouter` | `https://openrouter.ai/api/v1` |
| `opencode` | `https://opencode.ai/zen/go/v1` |
| `other` | set `AGENT_DEEP_API_BASE` |
| `none` | the Queen holds |

Set `AGENT_DEEP_API_KEY` for hosted providers. `AGENT_DEEP_TIMEOUT_MS` defaults
to 45000 because the tool loop makes several reasoning calls per cycle. The daily cap (`AGENT_DAILY_USD_CAP`) trips only when
`AGENT_USD_PER_MTOK_IN` / `AGENT_USD_PER_MTOK_OUT` are set; `0` means price unknown and leaves it inert.

**Temperature** (`AGENT_DEEP_TEMPERATURE`) is the sampling temperature for
every deep call. It defaults to `0.2`, low on purpose: a trading decision is
sampled once, and a higher value lets the same market read turn into a
different decision on the next cycle. `0.0` is deterministic and `2.0` is the
provider maximum; values outside `0.0-2.0` refuse to boot.

**Reasoning** (`REASONING_EFFORT`) is how much internal reasoning a deep call
may buy. It is the OpenAI-compatible `reasoning_effort` request field, so the
same spelling means the same thing on every provider:

| Value | Meaning |
|---|---|
| unset | the provider applies the model's own default |
| `none` | the cheapest thinking level, or no thinking at all |
| `low` | shallow reasoning |
| `medium` | the middle |
| `high` | the deepest reasoning the model offers |

A level the model does not support resolves to that model's default rather
than failing, so check what your model takes with
`POST /api/show` (Ollama) and pick from its `thinking.values`. A higher level
buys more tokens per call, which the daily cap then charges for.

```sh
# how much thinking the Queen gets per cycle
REASONING_EFFORT=medium
```

## Live switch

Live requires all four acks and real keys. There is no notional or leverage
ceiling — the account balance and the venue are the only hard facts.

```sh
MODE=live
DRY_RUN=false
QUEEN_BINANCE_API_KEY=...
QUEEN_BINANCE_API_SECRET=...
LIVE_ACK=I-ACCEPT-REAL-MONEY-RISK
AGENT_LIVE_ACK=QUEEN-OWNS-THE-DECISION
```

The key can also be a self-generated Ed25519 or RSA pair. Generate the pair
locally, register the public key on Binance, and keep the private key on this
host. Put the PEM in `QUEEN_BINANCE_PRIVATE_KEY_PATH` (read-only in the
container) or in `QUEEN_BINANCE_API_SECRET` with literal `\n` escapes.
`QUEEN_BINANCE_API_KEY_TYPE` is `auto` by default and selects the algorithm
from the PEM; set `ed25519` or `rsa` to force it. A PEM that parses as neither
is refused at boot rather than downgraded to HMAC.

```sh
QUEEN_BINANCE_API_KEY_TYPE=ed25519
QUEEN_BINANCE_PRIVATE_KEY_PATH=/keys/binance-private.pem
```

Create `./keys` before starting Compose, place the PEM there with `chmod 600`,
and keep both the directory and file owned by `PUID:PGID` (`1000:1000` by
default). The `./keys:/keys` mount is read-only; Docker would create a missing
host directory as root, which the engine user could not read. Set
`QUEEN_BINANCE_PRIVATE_KEY_PATH=/keys/<file>.pem`. The API key is the value
Binance issued when the public key was registered; the private key never
leaves the host. `QUEEN_BINANCE_API_SECRET` still takes the classic HMAC
secret.

Use `BINANCE_DEMO_API_BASE` for Binance demo. Say it plainly: on live this
system can lose the whole account.

On boot the engine reconciles with the venue before it will open risk: it
reads the account, the positions and the resting protective orders, adopts
them, and cancels any close-all order left on a coin it no longer holds. If
the account cannot be read, or the account is in hedge (dual-side) mode, it
pauses instead of trading. It re-reconciles every `AGENT_RECONCILE_SECS`
(default 300).

### Owner control

Set `CONTROL_TOKEN` to enable three authenticated routes. Without it they
answer `503` and the account cannot be flattened over HTTP at all.

```sh
curl -X POST -H "Authorization: Bearer $CONTROL_TOKEN" http://host/control/pause
curl -X POST -H "Authorization: Bearer $CONTROL_TOKEN" http://host/control/resume
curl -X POST -H "Authorization: Bearer $CONTROL_TOKEN" http://host/control/flatten
```

Pause stops new decisions and new risk; the exit guard keeps running, because
a pause must not leave a position without a stop. Flatten closes every open
position at market and pauses. Set `ALERT_WEBHOOK_URL` to get one line per
operational failure (rejected stop, venue book disagreement, stale feed).

## Data and backups

Everything is bind-mounted under `./data` next to `docker-compose.yml`:

```
data/
  autobees.sqlite                  # SQLite book
  logs/autobees.log.YYYY-MM-DD
  backups/autobees-YYYY-MM-DD.sqlite
  market-{paper|live}/             # raw JSONL evidence
    candles-YYYYMMDD.jsonl
    news-YYYYMMDD.jsonl
    funding-YYYYMMDD.jsonl
    open-interest-YYYYMMDD.jsonl
    instruments-YYYYMMDD.jsonl
    perception-YYYYMMDD.jsonl
  decisions/YYYYMMDD.jsonl
  equity/YYYYMMDD.jsonl
  theses/YYYYMMDD.jsonl
  calibration/YYYYMMDD.jsonl
  fills/YYYYMMDD.jsonl
  rejections/YYYYMMDD.jsonl
  metrics/daily-YYYYMMDD.json
  playbook/vN.md
  workers/                         # legacy worker memos; no new files
  runs/YYYYMMDD-HHMMSS.json
  traces/                          # only when AGENT_TRACE=true
```

Daily evidence (`market-*`, `decisions`, `equity`, `theses`, `calibration`,
`rejections`) is pruned after `ARCHIVE_RETENTION_DAYS` (default 365).
Playbooks, legacy worker memos, run manifests and backups are kept.

## Playbook drift check

From the repository before restarting a long-running engine, run:

```sh
cargo run --quiet --bin playbook -- drift
```

A `match=false` result means the database body and `docs/playbook/vN.md` differ. Treat that as a failed deployment: pause live new risk, inspect the diff, and repair it through `playbook store` and `playbook activate`. The check opens the database read-only; it does not create, migrate, update, or repair one. Do not `UPDATE` `queen_playbook` directly and do not mark the release green.

### Playbook contract checks

- `cargo run --quiet --bin playbook -- drift` must report `match=true` before a restart that changes the active body.
- `AGENT_CORRELATION_CAP=true` (the default) refuses a new open when a same-direction position's 30d daily return correlation is at or above 0.7. The check is fail-closed on a missing 1d feed; set it false only as an explicit rollback.
- `AGENT_SHORT_FADE_VETO=true` (the default) refuses a new short whose 15m RSI14 is at or above 70 while the 15m EMA20 is still rising: that geometry is a fade of a trend that has not turned, measured at −0.27% at 24h before costs over ~25,000 events. The reading is the code's own, on completed 15m bars; a failed fetch refuses the short.
- The range gate reads `range_pos_1h` only from the code's `structure-1h` reading. No model can supply it; a missing reading refuses new risk while `require_range_reading=true`.

### Paper account persistence

The paper ledger is snapshotted into SQLite (`meta`, key `ledger:paper`) after
every successful fill. On boot it is restored when the saved snapshot's start
cash matches `AUTOBEES_START_CASH`; otherwise the engine starts flat at the
configured cash. This keeps a paper position and its cash across restarts and
image rebuilds.

Live mode is intentionally not restored from this local snapshot: it must
reconcile with the venue first. To start a clean paper account, stop the engine
and delete the snapshot:

```sh
docker compose stop engine
sqlite3 data/autobees.sqlite "delete from meta where key='ledger:paper';"
docker compose start engine
```

The engine entrypoint runs as root just long enough to `chown -R` `./data` to
`PUID:PGID`, then drops privileges. Defaults are `1000:1000`; set them to your
host user if different:

```sh
echo "PUID=$(id -u)" >> .env
echo "PGID=$(id -g)" >> .env
```

Inspect and back up directly on the host:

```sh
ls -l data data/logs data/backups
sqlite3 data/autobees.sqlite '.tables'
docker compose exec engine sh -c 'ls -l /data /data/logs /data/backups'
```

## Shutdown

`docker compose down` / `docker stop` sends `SIGTERM`. The engine cancels the
loop, returns, checkpoints the WAL, and closes SQLite, so `autobees.sqlite-wal`
and `-shm` are removed. While the container is running those two files are
normal SQLite WAL files.

## Kill switch

`AGENT_ENABLED=false` initialises no agent module and exits with
`autobees boot — agent disabled`. Because the container exits, `restart: always`
will loop; use `docker compose stop engine` or scale the web service down if you
want a quiet host.

## Security posture

- engine: entrypoint drops to `PUID:PGID` (default 1000), `cap_drop: ALL`, `no-new-privileges`.
- web: non-root UID `1000`, capabilities dropped, unprivileged-port sysctl.
- backup: non-root UID `10001`.
- only `web` publishes ports; `engine` is exposed on the compose network only.
- Caddy only proxies `GET /health`, `/snapshot`, `/events` to the engine; the
  dashboard is static.

## TrueNAS SCALE

`docker-compose-truenas.yml` runs the same three containers on a NAS, where
the host already owns 80/443 for the TrueNAS web UI.

```sh
docker compose -f docker-compose-truenas.yml up -d --build
```

Open `http://<nas-ip>:8080/`. The dashboard is published on 8080/8443 rather
than 80/443, and those ports come from `TN_WEB_HTTP_PORT` /
`TN_WEB_HTTPS_PORT` — their own names, because the repo's `.env` sets
`WEB_HTTPS_PORT=443` for a normal host and that port is already taken on a
NAS. Reading the repo's `.env` there would fail the stack with "port is
already allocated".

Two more variables move the paths off the repo directory, which is what the
TrueNAS UI's "Install via YAML" needs: it copies the compose file into a
rendered directory, so relative paths resolve against that directory instead
of the repo.

| Variable | Default | What it is |
|---|---|---|
| `AUTOBEES_BUILD_CONTEXT` | `.` | the repo directory, used as the build context |
| `AUTOBEES_DATA_HOST` | `./data` | the host dataset the engine writes to |

The TrueNAS UI also runs `docker compose pull` on "Pull Images", which fails
for locally built images — hence `pull_policy: never` on all three services.

## Verified

```sh
cargo test                                   # 76/76
docker compose build                         # engine + web + backup
curl -fsS http://127.0.0.1:18080/            # 200
curl -fsS http://127.0.0.1:18080/health      # ok
curl -fsS http://127.0.0.1:18080/snapshot    # {"agent_enabled":true,...}
curl -sS -D- --max-time 2 http://127.0.0.1:18080/events  # text/event-stream
```
