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
docker compose down               # stop; the autobees-data volume survives
```

## Ports

`80`/`443` are configurable because another service may already own them
(for example a running beebots install):

```sh
WEB_HTTP_PORT=18080 WEB_HTTPS_PORT=18443 docker compose up -d
```

Set `PUBLIC_DOMAIN` to a domain that points at the host for automatic HTTPS;
leave it blank for plain HTTP.

## Model wiring

The deep tool loop talks to any OpenAI-compatible endpoint.

- **Ollama on the host:** the compose file maps `host.docker.internal` to the
  gateway. Default: `AGENT_DEEP_API_BASE=http://host.docker.internal:11434/v1`.
- **Remote provider:** set `AGENT_DEEP_API_BASE`, `AGENT_DEEP_API_KEY`, and
  `AGENT_DEEP_MODEL`.
- **Perception (Jev):** set `TYPESAFE_API_KEY`. Without it perception is
  fail-closed (empty scan), never a trade.
- **No model at all:** set `AGENT_DEEP_PROVIDER=none`; the Queen holds.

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

Use `BINANCE_DEMO_API_BASE` for Binance demo. Say it plainly: on live this
system can lose the whole account.

## Data and backups

The engine writes `/data/autobees.sqlite` on the `autobees-data` named volume.
The backup sidecar writes `/data/backups/autobees-YYYY-MM-DD.sqlite` daily.

Inspect without leaving a shell process:

```sh
docker compose exec engine sh -c 'ls -l /data /data/backups'
docker run --rm -v autobees-data:/data alpine ls -l /data/backups
```

To use a host bind mount instead, replace the volume with `./data:/data` and
make the host directory writable by UID `10001`:

```sh
mkdir -p data && sudo chown -R 10001:10001 data
```

## Kill switch

`AGENT_ENABLED=false` initialises no agent module and exits with
`autobees boot — agent disabled`. Because the container exits, `restart: always`
will loop; use `docker compose stop engine` or scale the web service down if you
want a quiet host.

## Security posture

- engine: non-root UID `10001`, `cap_drop: ALL`, `no-new-privileges`.
- web: non-root UID `1000`, capabilities dropped, unprivileged-port sysctl.
- backup: non-root UID `10001`.
- only `web` publishes ports; `engine` is exposed on the compose network only.
- Caddy only proxies `GET /health`, `/snapshot`, `/events` to the engine; the
  dashboard is static.

## Verified

```sh
cargo test                                   # 68/68
docker compose build                         # engine + web + backup
curl -fsS http://127.0.0.1:18080/            # 200
curl -fsS http://127.0.0.1:18080/health      # ok
curl -fsS http://127.0.0.1:18080/snapshot    # {"agent_enabled":true,...}
curl -sS -D- --max-time 2 http://127.0.0.1:18080/events  # text/event-stream
```
