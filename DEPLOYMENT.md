# Deployment Guide

## Overview

AutoBees deploys as a Docker Compose stack with three services:

| Service | Image | Purpose |
|---------|-------|---------|
| `engine` | `autobees-engine:local` | Rust binary + embedded Python |
| `web` | `autobees-web:local` | Caddy reverse proxy + dashboard (serves `/`) |
| `backup` | `autobees-backup:local` | Periodic SQLite + archive backup |

All services run as non-root user `autobees` (UID 10001 in container, mapped to `PUID:PGID` on host).

## Quick Start (Paper Mode)

```bash
# 1. Clone and configure
git clone https://github.com/your-org/autobees
cd autobees
cp .env.example .env

# 2. Set host UID/GID so data directory is writable
#    (Linux/macOS: use your `id -u` and `id -g`)
export PUID=$(id -u)
export PGID=$(id -g)

# 3. Build and start
docker compose up -d --build

# 4. Open dashboard
open http://localhost/
```

## Live Mode Deployment

### Prerequisites

1. **Binance API credentials** with futures trading permissions
2. **Self-generated Ed25519 or RSA key pair** (recommended over HMAC)
3. **NVIDIA GPU** with driver ≥ 550 (CUDA 12.1+) for Laya
4. **Docker Compose v2+** with NVIDIA Container Toolkit

### Generate Self-Generated Keys (Recommended)

```bash
# Ed25519 (preferred)
openssl genpkey -algorithm ed25519 -out ./keys/ed25519_private.pem
chmod 600 ./keys/ed25519_private.pem

# Or RSA PKCS#1 v1.5
openssl genpkey -algorithm rsa -pkeyopt rsa_keygen_bits:2048 -out ./keys/rsa_private.pem
chmod 600 ./keys/rsa_private.pem
```

### Configure .env for Live

```bash
# Mode
MODE=live
DRY_RUN=false
LIVE_ACK=I-ACCEPT-REAL-MONEY-RISK
AGENT_LIVE_ACK=QUEEN-OWNS-THE-DECISION

# Credentials (use ONE of these approaches)

# Option A: Self-generated Ed25519 (recommended)
QUEEN_BINANCE_API_KEY=your_api_key
QUEEN_BINANCE_API_KEY_TYPE=ed25519
QUEEN_BINANCE_PRIVATE_KEY_PATH=/keys/ed25519_private.pem

# Option B: Self-generated RSA
QUEEN_BINANCE_API_KEY=your_api_key
QUEEN_BINANCE_API_KEY_TYPE=rsa
QUEEN_BINANCE_PRIVATE_KEY_PATH=/keys/rsa_private.pem

# Option C: HMAC (legacy)
QUEEN_BINANCE_API_KEY=your_api_key
QUEEN_BINANCE_API_SECRET=your_hmac_secret
QUEEN_BINANCE_API_KEY_TYPE=hmac

# Control token (required for live)
CONTROL_TOKEN=your-strong-random-token

# Alerts (recommended)
ALERT_WEBHOOK_URL=https://your-webhook-endpoint
# Or Telegram
ALERT_TELEGRAM_BOT_TOKEN=your_bot_token
ALERT_TELEGRAM_CHAT_ID=your_chat_id
```

### Mount Keys Directory

Ensure `./keys` exists and is owned by `PUID:PGID`:

```bash
mkdir -p ./keys
chown ${PUID}:${PGID} ./keys
# Copy your private key there
cp /path/to/ed25519_private.pem ./keys/
chown ${PUID}:${PGID} ./keys/ed25519_private.pem
```

### Start Live

```bash
docker compose up -d --build
```

### Verify Live Boot

```bash
# Check logs
docker compose logs -f engine

# Look for:
# "live account reconciled: wallet XXXX"
# "autobees up: mode=live equity=XXXX positions=0 coins=N"
```

If boot fails with "live account refuses trading", check:
- API key permissions (futures trading enabled)
- API key type matches `QUEEN_BINANCE_API_KEY_TYPE`
- Private key path is correct and readable
- Account is not in hedge mode (v1 requires isolated margin)

## Directory Structure

```
/autobees
├── .env                    # Environment config (NOT in git)
├── docker-compose.yml
├── Dockerfile
├── data/                   # Persistent data (mounted at /data)
│   ├── autobees.sqlite     # SQLite database
│   ├── Laya-fit/         # Laya calibration files
│   ├── Laya-learner/     # Learner state
│   ├── logs/               # Rolling log files
│   └── *.jsonl             # Archive: runs, market, traces
├── keys/                   # Private keys (mounted at /keys:ro)
│   └── ed25519_private.pem
├── docs/playbook/          # Approved playbooks (mounted at /playbooks)
│   ├── v7.md
│   └── v8.md
└── deploy/
    ├── entrypoint.sh       # Container entrypoint
    ├── web.Dockerfile      # Caddy + dashboard
    └── backup.Dockerfile   # Backup service
```

## Entrypoint Behavior

`deploy/entrypoint.sh` runs as root, then drops privileges:

```bash
# 1. Chown /data to PUID:PGID
# 2. Create subdirectories: /data/Laya-fit, /data/Laya-learner, /data/logs
# 3. Drop to autobees user (UID 10001)
# 4. Exec autobees binary
```

## GPU Requirements

The engine needs GPU for Laya perception:

```yaml
# docker-compose.yml
deploy:
  resources:
    reservations:
      devices:
        - driver: nvidia
          count: 1
          capabilities: [gpu]
```

- **NVIDIA Container Toolkit** must be installed on host
- **Driver version** ≥ 550 (for CUDA 12.1+)
- **VRAM**: ≥ 8 GB recommended (4b model needs more than 0.8b)

To run without GPU (CPU fallback for Laya), remove the `deploy.resources` block and set `VEGAML_MODEL=0.8b` (smallest).

## Monitoring & Health Checks

### Health Endpoint

```bash
curl http://localhost/health
# Returns: ok
```

Docker health check (configured in Dockerfile):
```dockerfile
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS "http://127.0.0.1:${PORT}/health" || exit 1
```

### Dashboard

- **URL**: http://localhost/ (via Caddy on port 80/443)
- **Snapshot API**: `GET /snapshot` → full board state
- **Events SSE**: `GET /events` → real-time stream
- **Control**: `POST /control/*` (requires `CONTROL_TOKEN`)

### Logs

```bash
# Follow engine logs (structured JSON)
docker compose logs -f engine

# Filter for specific events
docker compose logs engine | grep -E "(decision|fill|guard|playbook)"

# Archive logs
ls -la data/logs/
# autobees.log, autobees.log.1, ... (daily rotation, 20MB max, 5 files)
```

### Key Log Lines

| Pattern | Meaning |
|---------|---------|
| `configuration loaded` | Boot config summary |
| `live account reconciled` | Live boot successful |
| `autobees up: mode=...` | Engine ready |
| `queen decision end` | Cycle complete with actions |
| `guard closed stop breach` | Guard action |
| `playbook_change` | Playbook approved/rejected |
| `shadow_abandoned` | Candidate window abandoned on promotion |

## Backup Service

The `backup` service runs periodically and backs up:

- SQLite database (`/data/autobees.sqlite`)
- Archive directory (`/data/*.jsonl`)
- Playbook exports (`/playbooks`)

Configure backup schedule in `deploy/backup.Dockerfile` (cron) or via environment.

### Manual Backup

```bash
# SQLite (use .backup for consistent snapshot)
docker compose exec engine sqlite3 /data/autobees.sqlite ".backup /data/backup-$(date +%F).sqlite"

# Full data directory
tar -czf autobees-backup-$(date +%F).tar.gz data/ docs/playbook/
```

## Scaling & Resources

### CPU/Memory Limits

```yaml
# docker-compose.yml
services:
  engine:
    deploy:
      resources:
        limits:
          cpus: '4'
          memory: 8G
        reservations:
          cpus: '2'
          memory: 4G
```

### Build Parallelism

```bash
# Override build jobs (default: 2)
CARGO_BUILD_JOBS=4 docker compose build engine
```

Or in Dockerfile ARG:
```dockerfile
ARG CARGO_BUILD_JOBS=2
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}
```

## TLS / HTTPS

Caddy (web service) provides automatic HTTPS when `PUBLIC_DOMAIN` is set:

```bash
# .env
PUBLIC_DOMAIN=autobees.example.com
WEB_HTTP_PORT=80
WEB_HTTPS_PORT=443
```

Caddy will:
- Obtain certificate via ACME (Let's Encrypt/ZeroSSL)
- Redirect HTTP → HTTPS
- Serve dashboard on 443

For self-signed or internal CA, mount certificates in `caddy-data` volume and configure `Caddyfile` manually.

## Upgrading

```bash
# 1. Pull latest code
git pull

# 2. Rebuild images
docker compose build --no-cache

# 3. Rolling restart (engine restarts, web/backup stay up)
docker compose up -d engine

# 4. Verify
docker compose logs -f engine
# Look for "autobees up: mode=..."
```

### Database Migrations

AutoBees uses `rusqlite` with embedded migrations. On startup, the engine:
1. Opens SQLite
2. Runs any pending migrations (idempotent)
3. Continues

No manual migration step needed. Backup before major version upgrades.

## Troubleshooting

### Engine Won't Start

| Symptom | Check |
|---------|-------|
| `permission denied` on `/data` | `PUID:PGID` match host user; `chown -R` data directory |
| `python3.11 not found` | GPU image has Python; CPU fallback needs `VEGAML_PYTHON_PATH` |
| `CUDA error` | NVIDIA driver ≥ 550; `nvidia-smi` works on host |
| `ConfigError: Missing LIVE_ACK` | Live mode requires both ack env vars |
| `ConfigError: DRY_RUN must be false` | Live mode requires `DRY_RUN=false` |

### No Trades in Paper Mode

| Symptom | Check |
|---------|-------|
| `perception_gate_skip` in journal | Perception gate vetoing all coins; lower `AGENT_PERCEPTION_GATE` or check Laya calibration |
| `daily spend cap` in logs | `AGENT_DAILY_USD_CAP` hit; set token prices or raise cap |
| `no model configured` | `AGENT_DEEP_PROVIDER=none` or provider misconfigured |
| `venue rules will reject` | `exchangeInfo` failed; check network to `fapi.binance.com` |

### Live Mode Refuses New Risk

| Symptom | Check |
|---------|-------|
| `new risk stays blocked` | Reconciler hasn't verified venue book yet; wait or check `AGENT_RECONCILE_SECS` |
| `wallet parity failed` | Local ledger ≠ venue; check `agent::book` logs |
| `protection sync failed` | Venue stops ≠ local stops; guard will re-sync on next tick |

### Dashboard Not Loading

| Symptom | Check |
|---------|-------|
| `502 Bad Gateway` | Engine not healthy; `docker compose logs engine` |
| `401 Unauthorized` on control | `CONTROL_TOKEN` not set or wrong |
| `SSE not connecting` | Caddy proxy config; check `web` service logs |

## Production Checklist

- [ ] `MODE=live`, `DRY_RUN=false`
- [ ] Both `LIVE_ACK` and `AGENT_LIVE_ACK` set correctly
- [ ] Binance API key has futures trading permission
- [ ] Self-generated Ed25519 key mounted at `/keys` (not HMAC)
- [ ] `CONTROL_TOKEN` set to strong random value
- [ ] `ALERT_WEBHOOK_URL` or Telegram configured
- [ ] `PUBLIC_DOMAIN` set for auto-HTTPS
- [ ] `PUID:PGID` match host user owning `./data` and `./keys`
- [ ] GPU available with NVIDIA Container Toolkit
- [ ] Backup schedule verified
- [ ] Log rotation configured (20MB/5 files default)
- [ ] Health check endpoint accessible
- [ ] Dashboard accessible via HTTPS
- [ ] Paper mode tested first with same config (except mode/acks)

## Rollback Procedure

```bash
# 1. Pause engine (stops new decisions, keeps positions)
curl -X POST -H "Authorization: Bearer $CONTROL_TOKEN" http://localhost/control/pause

# 2. Flatten if needed (closes positions)
curl -X POST -H "Authorization: Bearer $CONTROL_TOKEN" http://localhost/control/flatten

# 3. Stop services
docker compose down

# 4. Restore data from backup
tar -xzf autobees-backup-YYYY-MM-DD.tar.gz

# 5. Deploy previous version
git checkout <previous-tag>
docker compose up -d --build

# 6. Verify boot
docker compose logs -f engine
```

## Disaster Recovery

| Scenario | Recovery |
|----------|----------|
| SQLite corruption | Restore from backup service or manual `.backup` |
| Vegaml calibration lost | Re-run `kaggle/run_Laya_fit.sh` or download from archive |
| Playbook history lost | `docs/playbook/vN.md` files are tracked in git |
| Full host loss | Provision new host, restore `data/` + `keys/` + `docs/playbook/`, deploy |