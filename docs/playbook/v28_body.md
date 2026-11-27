## edge_thesis
1h trend is edge, not cross. Nov cascade: short cell (1h regime, symmetric short veto "no short while 1h prints ≥2 higher highs", 0.5% floor) → +57.1R/25 trades vs v27 +49.8R/31. Short veto removes 6 losing trades; no symmetric long veto admitted. Same entries, short-veto on. Cross carries no edge. What you exclude pays. 25 trades = 11 winners pay 14 losers; 9 targets pay 16 openings.

## risk_model
Stop: 2×ATR(14) 5m, pre-entry. Stop <0.5% price = no qualify (1 RT = 15bp = ⅓ risk); skip coin, never widen to fit. Target: 6.96R fixed at entry. Exit = stop, target, or guard. Tighten stop allowed; trim not. Risk 1% equity: size = 1% × equity ÷ stop dist. Leverage 5× default; margin = notional ÷ 5, must not trade stop picked. Max 2 open, 1 per coin + correlated cluster. Correlation threshold explicit: config parameter 0.5–0.8 × position cap 1–3.

## selection
Read 1h first. Card qualifies only in trend cell: 1h close right of EMA20, slope same way; symmetric short veto: suppress short if 1h prints ≥2 higher highs; 5m pair cross 0–4 bars; 1m cross 0–4 bars; stop clears 0.5%. Long needs price >1h EMA50; below = downtrend, bounce = trap. 1h EMA20 flat (slope <0.05%, price within 0.15%) → no cell, no position. No long while 1h prints ≥2 lower lows. Washout (1h RSI <30, bottom third): no long without completed 15m higher low + close >15m EMA20; no short without completed 1h close <prior 20-bar low. No cell → cash.

## invalidation
Stop written pre-entry = only invalidation. Trade ends: stop, target, or guard. Post-entry: tighten stop protective side, bring target closer, never inside distance floor. Never average, widen, move stop to profit before floor, re-enter same cross after stop-out. Reversal unavailable while position open.

## logging_requirement
Every open must log: stop_distance_pct, target_multiple (6.96R), cost_ratio_realised = (fees+slip)/stop_distance, slippage_bps = (fill−decision_mark)/entry×10000. Queen floor decision (admit|reject|override) + floor_reason printed on card. Audit trail of every decision.

## hedged_edge_thesis
This strategy operates with a hedged edge: the 1h trend provides directional bias, the short veto filters counter-trend shorts without affecting trend-following entries, and the cost model explicitly accounts for 15bp round-trip fees + slippage. The Queen's prose floor (0.5% stop + cost_ratio ≤0.30R) remains the final gate. Edge is concentrated in the trend cell + veto filtering; out-of-cell cash is intentional risk management, not missed opportunity.

## correlation_threshold
Explicit parameter: sweep 0.5–0.8 × caps 1–3 on both range and trend windows. In 14-day trend (Nov 2026): threshold 0.7 × cap 3 yielded n=8 trades, win=37.5%, sumR=+12.77, avgR=+1.596. Optimal threshold/cap pair identified per window and documented per run.