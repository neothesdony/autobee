# HTTP API Reference

AutoBees exposes a REST + SSE API for monitoring and control. All endpoints are served on the engine port (default 3000), proxied by Caddy on 80/443.

## Authentication

Control endpoints require a Bearer token configured via `CONTROL_TOKEN` environment variable. If unset, control surface is disabled (returns `503 Service Unavailable`).

```bash
curl -H "Authorization: Bearer $CONTROL_TOKEN" ...
```

## Endpoints

### Health Check

```http
GET /health
```

**Response**: `200 OK` with body `ok`

**Use case**: Docker health check, load balancer probe

---

### Snapshot (Board State)

```http
GET /snapshot
```

**Response**: `200 OK` with `Snapshot` JSON

```json
{
  "agent_enabled": true,
  "mode": "paper",
  "dry_run": true,
  "started_at": 1700000000,
  "paused": false,
  "equity": "10042.35",
  "start_equity": "10000.00",
  "positions": {
    "BTCUSDT": {
      "symbol": "BTCUSDT",
      "quantity": "0.05",
      "entry_price": "42000.00",
      "mark_price": "42500.00",
      "unrealized_pnl": "25.00",
      "stop_price": "41000.00",
      "take_profit_price": "44000.00",
      "leverage": 10,
      "side": "long",
      "thesis": "Structure: rising + intact higher lows. Flow: positive funding + bullish news.",
      "invalidation": "Close below 20-bar low on volume",
      "opened_at": 1700000000
    }
  },
  "marks": {
    "BTCUSDT": "42500.00",
    "ETHUSDT": "2600.00"
  },
  "gate_summary": {
    "BTCUSDT": { "label": "opportunity", "confidence": 0.82, "vetoed": false },
    "ETHUSDT": { "label": "no_edge", "confidence": 0.65, "vetoed": true }
  },
  "veto_summary": {
    "floor": 0,
    "correlation": 0,
    "short_fade": 0,
    "protection_age": 0,
    "margin": 0,
    "leverage": 0
  },
  "calibration": {
    "brier_score": 0.18,
    "expectancy_r": 0.45,
    "drawdown_pct": 0.03,
    "sample_size": 47
  },
  "recent_activity": [
    { "ts": 1700000100, "kind": "decision", "text": "Opened BTCUSDT long 0.05 @ 42000" },
    { "ts": 1700000200, "kind": "fill", "text": "Filled BTCUSDT long 0.05 @ 42001 (fee 2.10)" }
  ],
  "playbook_version": 7,
  "playbook_reason": "owner seed",
  "playbook_body": "...",
  "pending_playbook": null,
  "max_positions": 10,
  "trigger": "15m",
  "fee_bps": 4,
  "spend_cap": 2,
  "provider": "laya",
  "model": "deepseek-v4.1-flash",
  "reasoning_effort": "low",
  "review_min": 60,
  "watchlist": ["BTCUSDT", "ETHUSDT"],
  "demo": false
}
```

**Fields**:
- `positions`: Map of symbol → position details
- `marks`: Current mark prices (venue or paper)
- `gate_summary`: Per-coin perception gate result
- `veto_summary`: Count of code vetoes by reason
- `calibration`: Aggregate calibration metrics
- `recent_activity`: Last N journal entries for dashboard
- `pending_playbook`: Candidate playbook under review (if any)

---

### Server-Sent Events (Real-time Stream)

```http
GET /events
```

**Response**: `200 OK`, `Content-Type: text/event-stream`

**Event Format**:
```
event: <kind>
data: <JSON payload>

```

**Event Kinds**:

| Kind | Payload | Description |
|------|---------|-------------|
| `connected` | `{}` | Initial connection (comment) |
| `snapshot` | `Snapshot` | Full board state (periodic) |
| `decision` | `{ actions, rationale, reviewed }` | Queen decision completed |
| `fill` | `{ coin, side, qty, price, fee, leverage }` | Order filled |
| `guard` | `{ action, coin, reason }` | Guard action (stop, tp, stale) |
| `playbook_change` | `{ status, version, actor, reason? }` | Playbook approved/rejected |
| `perception_gate_skip` | `{ reason }` | Cycle skipped by perception gate |
| `lag` | `{ error }` | SSE buffer lag detected |

**Example**:
```bash
curl -N http://localhost/events
# event: connected
# data: {}
#
# event: snapshot
# data: {"equity":"10042.35",...}
#
# event: decision
# data: {"actions":[{"action":"open","coin":"BTCUSDT",...}],"rationale":"...","reviewed":[{"coin":"BTCUSDT","gate":"1m cross 12>4"}]}
```

---

### Control: Pause

```http
POST /control/pause
Authorization: Bearer <token>
```

**Response**: `200 OK`
```json
{ "paused": true }
```

**Effect**: Sets `paused=true` on QueenLoop. No new decisions; existing positions keep protection. Reflects immediately on `/snapshot`.

---

### Control: Resume

```http
POST /control/resume
Authorization: Bearer <token>
```

**Response**: `200 OK`
```json
{ "paused": false }
```

**Effect**: Sets `paused=false`. Queen resumes on next trigger.

---

### Control: Flatten

```http
POST /control/flatten
Authorization: Bearer <token>
```

**Response**: `200 OK`
```json
{ "flatten": "requested", "paused": true }
```

**Effect**: 
1. Sets `paused=true` (no new opens)
2. Notifies `flatten` channel → Guard loop closes all positions
3. Positions close at market (respecting venue liquidity)

---

### Control: Approve Playbook

```http
POST /control/playbook/approve
Authorization: Bearer <token>
Content-Type: application/json

{ "version": 8 }
```

**Response**: `200 OK`
```json
{ "active": 8 }
```

**Requirements**:
- Version must exist and be inactive
- Version must be > current active version
- Review status must not be `rejected` or `superseded` (missing review allowed)

**Side Effects**:
- Activates playbook in memory
- Exports to `PLAYBOOK_EXPORT_DIR/v{version}.md`
- Updates review status to `approved`
- Supersedes older pending reviews
- Abandons any running shadow window for this version
- Publishes `playbook_change` event
- Refreshes snapshot immediately

**Errors**:
| Status | Reason |
|--------|--------|
| `401` | Invalid/missing token |
| `503` | Control disabled or no engine running |
| `404` | Version not found |
| `409` | Not a newer inactive proposal, or review rejected/superseded |

---

### Control: Reject Playbook

```http
POST /control/playbook/reject
Authorization: Bearer <token>
Content-Type: application/json

{ "version": 8, "reason": "the edit cuts a guard" }
```

**Response**: `200 OK`
```json
{ "rejected": 8 }
```

**Requirements**:
- Version must exist and be inactive
- Version must be > current active version

**Side Effects**:
- Records rejection in audit trail
- Updates review status to `rejected`
- Clears pending playbook from snapshot
- Publishes `playbook_change` event

**Errors**: Same as approve, plus `400` if reason is empty (defaults to "rejected without a reason").

---

## Error Responses

All errors follow this format:

```json
{
  "error": "description"
}
```

Or for control endpoints:

```json
{ "error": "bad token" }
```

With appropriate HTTP status:
- `400` Bad Request (malformed body)
- `401` Unauthorized (bad token)
- `403` Forbidden (not used)
- `404` Not Found
- `409` Conflict (business rule violation)
- `503` Service Unavailable (control disabled, no engine)

---

## Dashboard Usage

The web dashboard (served by Caddy at `/`) consumes:
- `/snapshot` on load + periodic refresh
- `/events` (SSE) for real-time updates
- `/control/*` for operator actions (pause, flatten, playbook approve/reject)

### Example: Custom Dashboard

```html
<!DOCTYPE html>
<html>
<head>
  <title>AutoBees Monitor</title>
</head>
<body>
  <h1>AutoBees</h1>
  <div id="equity">Loading...</div>
  <div id="positions"></div>
  <div id="log"></div>

  <script>
    const token = "YOUR_CONTROL_TOKEN"; // For control buttons
    
    // Snapshot
    async function loadSnapshot() {
      const res = await fetch('/snapshot');
      const snap = await res.json();
      document.getElementById('equity').textContent = `Equity: $${snap.equity}`;
      document.getElementById('positions').textContent = 
        JSON.stringify(snap.positions, null, 2);
    }
    
    // SSE
    const es = new EventSource('/events');
    es.onmessage = (e) => {
      const event = JSON.parse(e.data);
      document.getElementById('log').prepend(
        document.createTextNode(`${new Date().toISOString()} ${e.type}: ${JSON.stringify(event)}\n`)
      );
    };
    
    // Control
    async function pause() {
      await fetch('/control/pause', { 
        method: 'POST', 
        headers: { 'Authorization': `Bearer ${token}` } 
      });
      loadSnapshot();
    }
    
    loadSnapshot();
    setInterval(loadSnapshot, 30000);
  </script>
</body>
</html>
```

---

## Rate Limits

No explicit rate limiting on API endpoints. The engine's internal `BINANCE_RPS` (default 20) limits venue calls, not API calls.

---

## CORS

CORS is not configured (engine expects same-origin via Caddy proxy). For external dashboard, configure Caddy:

```caddyfile
# Caddyfile
autobees.example.com {
    reverse_proxy engine:3000
    header Access-Control-Allow-Origin *
    header Access-Control-Allow-Methods "GET, POST, OPTIONS"
    header Access-Control-Allow-Headers "Authorization, Content-Type"
}
```

---

## Versioning

API is versioned by the engine version. Breaking changes to `/snapshot` schema or event kinds will coincide with major engine releases. The `playbook_version` in snapshot tracks the active playbook, not the API version.