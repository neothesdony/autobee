# Implementation Plan: Hard Gates for Trend Short Entries

**Objective**: Convert advisory playbook vetoes into enforced code gates that prevent the four loss patterns identified:
1. Shorts at low 1h range_pos (< 0.25) with valid 15m structure that decays rapidly
2. 15m confirming bars with collapsed volume (vol_ratio < 0.8)
3. New trend risk when calibration is degraded (pooled Brier > 0.25, win rate < 40%)
4. Exchange protection failures (stop not placed, reduce-only rejects)

---

## P0 Gates — New `src/agent/gate.rs`

### File Structure
```
src/agent/
├── gate.rs           # NEW — entry gates
├── gate_test.rs      # NEW — gate tests
└── mod.rs            # ADD: pub mod gate;
```

### Gate 1: Range Position Floor for Shorts

**Location**: `gate.rs` → `fn range_pos_gate()`

```rust
use crate::market::indicators::{range_window, range_position};
use crate::exchange::types::Candle;
use rust_decimal::Decimal;

/// Minimum 1h range position for trend shorts.
/// Below this, the structure is mean-reversion territory regardless of 15m confirmation.
pub const TREND_SHORT_MIN_RANGE_POS: f64 = 0.25;

/// Gate: refuse shorts at 1h range_pos < 0.25 even with completed 15m lower high.
pub fn range_pos_gate(
    candles_1h: &[Candle],
    side: crate::agent::types::Side,
) -> Result<(), GateReject> {
    if side != crate::agent::types::Side::Short {
        return Ok(());
    }
    let window = range_window(candles_1h);
    let pos = range_position(window).ok_or(GateReject::NoRange)?;
    let pos_f64 = pos.to_f64().ok_or(GateReject::NoRange)?;
    if pos_f64 < TREND_SHORT_MIN_RANGE_POS {
        return Err(GateReject::RangePosTooLow { pos: pos_f64 });
    }
    Ok(())
}
```

### Gate 2: 15m Volume Ratio on Confirming Bar

**Location**: `gate.rs` → `fn volume_confirmation_gate()`

```rust
use crate::market::candles::volume_ratio_15m;

/// Minimum 15m volume ratio on the confirming bar (lower-high for shorts, higher-low for longs).
/// A confirming bar on collapsed volume (< 0.8x baseline) is not confirmation — it's drift.
pub const MIN_CONFIRM_VOL_RATIO: f64 = 0.8;

/// Gate: require confirming 15m bar to have volume_ratio >= 0.8.
pub fn volume_confirmation_gate(
    candles_15m: &[Candle],
    side: crate::agent::types::Side,
) -> Result<(), GateReject> {
    let vr = volume_ratio_15m(candles_15m).ok_or(GateReject::NoVolumeRatio)?;
    let vr_f64 = vr.to_f64().unwrap_or(0.0);
    if vr_f64 < MIN_CONFIRM_VOL_RATIO {
        return Err(GateReject::ConfirmVolTooLow { vol_ratio: vr_f64 });
    }
    Ok(())
}
```

### Gate 3: Calibration Degradation Gate

**Location**: `gate.rs` → `fn calibration_gate()`

```rust
use crate::agent::memory::CalibrationPool;

/// Maximum pooled Brier for new trend entries.
/// Above this, the Queen's confidence is uncalibrated — size to zero (refuse).
pub const MAX_BRIER_FOR_TREND: f64 = 0.25;

/// Minimum live win rate for trend class (as fraction, e.g., 0.40 = 40%).
pub const MIN_TREND_WIN_RATE: f64 = 0.40;

/// Gate: refuse new trend opens when calibration is degraded.
pub fn calibration_gate(pool: &CalibrationPool, class: &str) -> Result<(), GateReject> {
    if class != "trend" {
        return Ok(());
    }
    if pool.effective_brier > MAX_BRIER_FOR_TREND {
        return Err(GateReject::BrierTooHigh { brier: pool.effective_brier });
    }
    let live_wr = if pool.live_samples > 0 {
        pool.live_hits as f64 / pool.live_samples as f64
    } else {
        1.0 // no live data yet — allow, paper weight will apply
    };
    if pool.live_samples >= 10 && live_wr < MIN_TREND_WIN_RATE {
        return Err(GateReject::WinRateTooLow { win_rate: live_wr, samples: pool.live_samples });
    }
    Ok(())
}
```

### Rejection Types

```rust
#[derive(Debug, thiserror::Error)]
pub enum GateReject {
    #[error("short at 1h range_pos {pos:.3} < 0.25 — mean-reversion territory")]
    RangePosTooLow { pos: f64 },
    #[error("15m confirming bar vol_ratio {vol_ratio:.2f} < 0.80 — not a confirmation")]
    ConfirmVolTooLow { vol_ratio: f64 },
    #[error("pooled Brier {brier:.3f} > 0.250 — confidence uncalibrated")]
    BrierTooHigh { brier: f64 },
    #[error("live trend win rate {win_rate:.1%} < 40% over {samples} trades")]
    WinRateTooLow { win_rate: f64, samples: i64 },
    #[error("no range reading available")]
    NoRange,
    #[error("no volume ratio available")]
    NoVolumeRatio,
    #[error("1h structure unreadable: {0}")]
    StructureUnreadable(String),
}
```

---

## Integration: Where Gates Are Called

### 1. In `src/agent/execute.rs` — Before Physical Validation

```rust
// ADD at top of execute_actions, before the per-action loop:
use crate::agent::gate::{range_pos_gate, volume_confirmation_gate, calibration_gate, GateReject};

// Inside the Open/Add action handling (around line 257):
if matches!(intent.action, Action::Open | Action::Add) {
    if let Some(coin) = intent.coin.as_deref() {
        // Fetch 1h and 15m candles
        let market = self.market.as_deref().ok_or("no market")?;
        let candles_1h = market.candles(coin, "1h", 200).await?;
        let candles_15m = market.candles(coin, "15m", 200).await?;
        
        // Gate 1: Range position
        if let Err(e) = range_pos_gate(&candles_1h, intent.side.unwrap_or(Side::Long)) {
            self.record_code_veto(coin, &format!("gate: {e}"), decision_id);
            continue;
        }
        
        // Gate 2: Volume confirmation
        if let Err(e) = volume_confirmation_gate(&candles_15m, intent.side.unwrap_or(Side::Long)) {
            self.record_code_veto(coin, &format!("gate: {e}"), decision_id);
            continue;
        }
    }
}

// Gate 3: Calibration — once per cycle, before action loop
let pool = self.memory.pooled_calibration()?;
if let Err(e) = calibration_gate(&pool, "trend") {
    // Apply to all trend opens this cycle
    for action in &decision.actions {
        if action.edge_class == EdgeClass::Trend && matches!(action.action, Action::Open | Action::Add) {
            if let Some(coin) = action.coin.as_deref() {
                self.record_code_veto(coin, &format!("gate: {e}"), decision_id);
            }
        }
    }
}
```

### 2. In `src/agent/validate.rs` — Add Gate Rejection to Physical Layer

```rust
// In physical_validate, after structural checks but before cost check:
use crate::agent::gate::GateReject;

// The gates already ran in execute.rs, but keep a fallback here for safety
// (e.g., if a decision bypasses execute_actions somehow)
```

---

## P1: BinanceExecutor Stop Placement Fix

### File: `src/exchange/binance/executor.rs`

**Problem**: HYPEUSDT trade 71 — stop not placed, reduce-only close rejected (-2022), venue closed during reconcile.

**Root Cause**: `sync_protection` called after fill, but stop order placement can fail silently. The guard then can't close on stop breach.

**Fix**: Verify stop placement immediately after fill; on `-2022` reduce-only reject, query position state before retrying.

```rust
// In place() or a new place_with_protection() method:

async fn place_with_protection(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
    let fill = self.place(req).await?;
    
    // If this was an open/add with stop_px/take_profit_px, verify placement
    if (req.stop_px.is_some() || req.take_profit_px.is_some()) && !fill.qty.is_zero() {
        // Wait briefly for order to be acknowledged
        tokio::time::sleep(Duration::from_millis(100)).await;
        
        // Query open orders to confirm stop/TP placed
        let orders = self.open_orders(&fill.symbol).await?;
        let has_stop = req.stop_px.is_some() && orders.iter().any(|o| 
            o.stop_price == req.stop_px && o.reduce_only
        );
        let has_tp = req.take_profit_px.is_some() && orders.iter().any(|o|
            o.price == req.take_profit_px && o.reduce_only
        );
        
        if req.stop_px.is_some() && !has_stop {
            tracing::warn!(symbol = %fill.symbol, "stop order not found after fill, retrying");
            // Retry stop placement once
            let _ = self.place_stop_order(&fill.symbol, fill.side.exit_side(), fill.qty, req.stop_px.unwrap()).await;
        }
        if req.take_profit_px.is_some() && !has_tp {
            // Similar retry for TP
        }
    }
    
    Ok(fill)
}
```

### Handle `-2022` Reduce-Only Reject in Guard

**File**: `src/agent/guard.rs` — `run()` method

```rust
Err(err) => {
    let err_str = err.to_string();
    if err_str.contains("-2022") {
        // Reduce-only rejected: position may already be flat (stop filled)
        // Query venue position before counting as unclosed
        if let Ok(pos_qty) = self.venue.position_qty(&pos.symbol).await {
            if pos_qty.is_zero() {
                tracing::debug!(symbol = %pos.symbol, "reduce-only rejected but position flat — stop likely filled");
                // Book the exit via reconcile instead of counting as unclosed
                self.reconcile_due.store(true, Ordering::Relaxed);
                continue;
            }
        }
    }
    unclosed += 1;
}
```

---

## P1: Require 1h Structure Confirmation for Low Range Pos

### Enhancement to Gate 1

```rust
// In gate.rs, extend range_pos_gate:

pub fn range_pos_gate(
    candles_1h: &[Candle],
    side: crate::agent::types::Side,
) -> Result<(), GateReject> {
    if side != crate::agent::types::Side::Short {
        return Ok(());
    }
    let window = range_window(candles_1h);
    let pos = range_position(window).ok_or(GateReject::NoRange)?;
    let pos_f64 = pos.to_f64().ok_or(GateReject::NoRange)?;
    
    // Stricter requirement below 0.35: need 1h lower_lows >= 2
    if pos_f64 < 0.35 {
        let lower_lows = count_lower_lows_1h(candles_1h)?;
        if lower_lows < 2 {
            return Err(GateReject::StructureUnreadable(
                format!("1h range_pos {:.3} < 0.35 requires lower_lows >= 2, got {}", pos_f64, lower_lows)
            ));
        }
    }
    
    if pos_f64 < TREND_SHORT_MIN_RANGE_POS {
        return Err(GateReject::RangePosTooLow { pos: pos_f64 });
    }
    Ok(())
}

fn count_lower_lows_1h(candles: &[Candle]) -> Result<usize, GateReject> {
    // Use existing 1h lower_lows logic from indicators/readings
    // Return count of completed lower lows in last N bars
}
```

---

## Testing Plan

### Unit Tests (`gate_test.rs`)

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::types::Candle;
    use crate::market::candles::walk;
    use crate::agent::types::Side;

    #[test]
    fn range_pos_gate_allows_short_above_025() {
        let candles = walk(200, 0.01, 1); // trending down
        assert!(range_pos_gate(&candles, Side::Short).is_ok());
    }

    #[test]
    fn range_pos_gate_rejects_short_below_025() {
        // Create candles where price is at bottom of range
        let candles = walk_washed_out(200, 0.005, 2); // low vol, range-bound
        let result = range_pos_gate(&candles, Side::Short);
        assert!(matches!(result, Err(GateReject::RangePosTooLow { pos }) if pos < 0.25));
    }

    #[test]
    fn volume_confirmation_gate_rejects_collapsed_volume() {
        let candles = walk_low_vol(200, 0.002, 3); // vol_ratio ~0.3
        let result = volume_confirmation_gate(&candles, Side::Short);
        assert!(matches!(result, Err(GateReject::ConfirmVolTooLow { vol_ratio }) if vol_ratio < 0.8));
    }

    #[test]
    fn calibration_gate_rejects_high_brier() {
        let pool = CalibrationPool {
            effective_brier: 0.30,
            live_samples: 20,
            live_hits: 5,
            ..Default::default()
        };
        let result = calibration_gate(&pool, "trend");
        assert!(matches!(result, Err(GateReject::BrierTooHigh { brier }) if brier > 0.25));
    }

    #[test]
    fn calibration_gate_rejects_low_win_rate() {
        let pool = CalibrationPool {
            effective_brier: 0.20,
            live_samples: 20,
            live_hits: 5, // 25% win rate
            ..Default::default()
        };
        let result = calibration_gate(&pool, "trend");
        assert!(matches!(result, Err(GateReject::WinRateTooLow { win_rate, samples }) 
            if win_rate < 0.40 && samples >= 10));
    }
}
```

### Integration Test

```rust
#[tokio::test]
async fn execute_actions_rejects_trend_short_at_low_range_pos() {
    let mut loop = test_queen_loop().await;
    loop.cfg.agent_correlation_cap = false; // simplify
    
    // Mock market returning low range_pos candles
    let market = MockMarket::with_candles(walk_washed_out(200, 0.005, 99));
    loop.market = Some(Arc::new(market));
    
    let decision = QueenDecision {
        actions: vec![QueenIntent {
            action: Action::Open,
            coin: Some("BTCUSDT".into()),
            side: Some(Side::Short),
            size_usd: Some(Decimal::from(500)),
            leverage: Some(5.0),
            stop_px: Some(Decimal::from(65000)),
            edge_class: EdgeClass::Trend,
            confidence: 0.6,
            ..Default::default()
        }],
        rationale: "test".into(),
    };
    
    loop.execute_actions(&decision, exec_env).await;
    
    // Verify veto recorded
    let veto = loop.memory.recent_journal_kinds(&["code_veto"], 10).unwrap();
    assert!(veto.iter().any(|v| v.text.contains("RangePosTooLow")));
}
```

---

## Rollout Strategy

| Phase | Action | Validation |
|-------|--------|------------|
| **1** | Add `gate.rs` with three gates, unit tests | `cargo test gate` passes |
| **2** | Wire gates into `execute.rs` before physical validation | Paper run: verify vetos appear in journal for historical losing setups |
| **3** | Add BinanceExecutor stop verification + -2022 handling | Simulate fill + failed stop placement; verify retry |
| **4** | Deploy to paper mode for 48h | No live capital at risk; verify gate triggers on real data |
| **5** | Enable in live mode | Monitor veto rate, equity curve |

---

## Metrics to Watch

| Metric | Target | Alert If |
|--------|--------|----------|
| `gate_veto_rate` (trend shorts) | 20-40% of attempted trend shorts | < 10% (gates too loose) or > 60% (too tight) |
| Trend short win rate (live) | > 40% | < 30% after 20 trades |
| Pooled Brier (trend) | < 0.25 | > 0.30 for 5+ cycles |
| `-2022` reduce-only rejects | 0 | > 0 in any cycle |
| Stop placement failure rate | 0% | > 0% |

---

## Files to Modify

| File | Change Type |
|------|-------------|
| `src/agent/gate.rs` | NEW |
| `src/agent/gate_test.rs` | NEW |
| `src/agent/mod.rs` | ADD `pub mod gate;` |
| `src/agent/execute.rs` | CALL gates before validation |
| `src/exchange/binance/executor.rs` | ADD stop verification after fill |
| `src/agent/guard.rs` | HANDLE `-2022` by querying venue |
| `src/market/indicators.rs` | EXPORT `volume_ratio_15m`, `count_lower_lows_1h` |
| `Cargo.toml` | ADD `thiserror` if not present |