#!/usr/bin/env python3
"""
Calibrate the V2 gate (2-way UP/DOWN) on remote Laya.
Uses extreme oversampling to balance UP (LONG) vs DOWN (SHORT+HOLD).
"""

import json
import random
import requests
import time

LAYA_URL = "http://192.168.200.107:8000"

# V2 gate question (2-way UP/DOWN)
questions_v2 = {
    'gate_v2': {
        'type': 'choice',
        'instructions': 'Forecast: over the next 4 completed 15m bars (60 minutes), which way does this coin close move relative to the current mid-price? The state contains 1h/15m/5m/1m structure, volume, and flow.',
        'criteria': {
            'UP': {'description': 'close > mid-price'},
            'DOWN': {'description': 'close < mid-price'}
        }
    }
}

def load_training_data():
    rows = [json.loads(line) for line in open('/home/thesdony/AutoBees/data/perception-train.jsonl')]
    long_rows = [r for r in rows if r['expected']['gate'] == 'LONG']
    hold_rows = [r for r in rows if r['expected']['gate'] == 'HOLD']
    short_rows = [r for r in rows if r['expected']['gate'] == 'SHORT']
    return long_rows, hold_rows, short_rows

def prepare_v2_training(long_rows, hold_rows, short_rows):
    """Map V1 labels to V2: LONG→UP, SHORT+HOLD→DOWN"""
    up_rows = long_rows
    down_rows = short_rows + hold_rows
    
    # Extreme oversampling: target ~2000 UP, ~2000 DOWN
    # We have ~640 LONG, ~4372 HOLD
    # Sample with replacement for UP, without for DOWN (plenty of HOLD)
    fit_rows = []
    fit_rows.extend(random.choices(up_rows, k=2000))
    fit_rows.extend(random.sample(down_rows, 2000))
    random.shuffle(fit_rows)
    
    print(f'V2 Training: UP={len(up_rows)}→2000, DOWN={len(down_rows)}→2000')
    return fit_rows

def fit_chunk(chunk, questions):
    payload = {
        'rows': [{
            'state': r['state'],
            'questions': questions,
            'gold': {'gate_v2': 'UP' if r['expected']['gate'] == 'LONG' else 'DOWN'}
        } for r in chunk],
        'questions': questions
    }
    
    r = requests.post(f'{LAYA_URL}/v1/fit',
        json=payload,
        headers={'Authorization': 'Bearer local', 'Content-Type': 'application/json'},
        timeout=300)
    return r

def main():
    print("Loading training data...")
    long_rows, hold_rows, short_rows = load_training_data()
    
    print("Preparing V2 training set...")
    fit_rows = prepare_v2_training(long_rows, hold_rows, short_rows)
    
    # Fit in chunks of 100
    chunk_size = 100
    total_chunks = len(fit_rows) // chunk_size + (1 if len(fit_rows) % chunk_size else 0)
    
    for i in range(0, len(fit_rows), chunk_size):
        chunk = fit_rows[i:i+chunk_size]
        chunk_num = i // chunk_size + 1
        print(f'\nChunk {chunk_num}/{total_chunks}: {len(chunk)} rows...')
        
        r = fit_chunk(chunk, questions_v2)
        print(f'  Status: {r.status_code}')
        
        if r.status_code == 200:
            result = r.json()
            print(f'  Heads: {result.get("heads")}')
            if 'calibration' in result:
                cal = result['calibration']
                qg = cal.get('questions', {}).get('gate_v2', {})
                band = cal.get('band', {}).get('gate_v2')
                print(f'  Band: {band}, temp={qg.get("temperature")}, qhat={qg.get("qhat")}')
                if 'serving' in result:
                    print(f'  Serving: {result["serving"]}')
        else:
            print(f'  Error: {r.text[:500]}')
        
        time.sleep(1)  # Be nice to the server
    
    # Test after calibration
    print("\n\n=== Testing calibrated V2 gate ===")
    test_cases = [
        ('HOLD state', 'equity=2800 marks={"BTCUSDT":100000} positions=[] tape=[] news=[]'),
        ('Strong LONG', 'equity=2800 marks={"BTCUSDT":100000} positions=[] tape=[{"coin":"BTCUSDT","last_completed_1h_close":100000,"rsi_1h":25,"vs_ema_1h_pct":-10,"slope_1h_pct":-5,"range_1h":0.05,"vs_ema_15m_pct":-8,"higher_lows_15m":5,"volume_ratio_15m":3.0,"volume_ratio_bars":10,"rsi_15m":28,"atr_15m_pct":2,"rsi_5m":30,"vs_ema_5m_pct":-6,"volume_ratio_5m":2.5,"atr_5m_pct":1.5,"rsi_1m":32,"vs_ema_1m_pct":-4,"volume_ratio_1m":2,"funding":-0.0001}] news=[{"title":"BTC breaks resistance","ts":1700000000}]'),
        ('Strong SHORT', 'equity=2800 marks={"BTCUSDT":60000} positions=[] tape=[{"coin":"BTCUSDT","last_completed_1h_close":60000,"rsi_1h":80,"vs_ema_1h_pct":10,"slope_1h_pct":5,"range_1h":0.95,"vs_ema_15m_pct":8,"higher_lows_15m":0,"volume_ratio_15m":0.3,"volume_ratio_bars":10,"rsi_15m":85,"atr_15m_pct":3,"rsi_5m":90,"vs_ema_5m_pct":6,"volume_ratio_5m":0.5,"atr_5m_pct":2.5,"rsi_1m":92,"vs_ema_1m_pct":4,"volume_ratio_1m":0.4,"funding":0.001}] news=[{"title":"BTC crashes below support","ts":1700000000}]'),
    ]
    
    for name, state in test_cases:
        r = requests.post(f'{LAYA_URL}/v1/systemone',
            json={'state': state, 'questions': questions_v2},
            headers={'Authorization': 'Bearer local', 'Content-Type': 'application/json'},
            timeout=60)
        if r.status_code == 200:
            ans = r.json()['answers']['gate_v2']
            print(f'{name}:')
            print(f'  choice: {ans["choice"]}')
            print(f'  probabilities: {ans["probabilities"]}')
            print(f'  confidence: {ans["confidence"]:.4f}')
            print(f'  answer_confidence: {ans["answer_confidence"]:.4f}')
            print(f'  calibrated: {ans.get("calibrated")}, route: {ans.get("route")}')
        else:
            print(f'{name}: ERROR {r.status_code} - {r.text[:200]}')
        print()

if __name__ == '__main__':
    main()