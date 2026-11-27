# Vegaml Migration Plan for AutoBees

## Goal

Replace the current HTTP-based Laya judge (`HttpJudge` → `laya-serve` → `POST /v1/systemone`) with an embedded vegaml engine (`laya.Agent(vegaml=True)`) running in-process via PyO3.

---

## Current Architecture (To Be Replaced)

```
AutoBees (Rust)
    │
    ├─ HttpJudge (implements Judge trait)
    │   └─ typesafe-sdk::Client
    │       └─ HTTP POST /v1/systemone
    │           └─ laya-serve (Python, port 8000)
    │               └─ laya-beebots-futures checkpoint
```

**Pain points this migration solves:**
- Separate Python process to manage (laya-serve)
- 512/1024 token context limit
- No multimodal support
- No continuous learning
- Manual confidence thresholds
- Network latency on every judgment

---

## Target Architecture

```
AutoBees (Rust)
    │
    ├─ VegamlJudge (implements Judge trait)
    │   └─ PyO3 → laya.Agent(vegaml=True)
    │       ├─ 0.8B frozen reader (73k tokens)
    │       ├─ Fitted heads (per-question, trained via fit())
    │       ├─ Calibration (temperature + conformal + band)
    │       └─ Multimodal: image, audio, video
    │
    └─ (Optional) RouterJudge
        ├─ Fast path: current HttpJudge for short English text
        └─ Vega path: VegamlJudge for long context, multimodal, fitted heads
```

---

## Implementation Phases

### Phase 0: Prerequisites (Week 1)

| Task | Description |
|------|-------------|
| 0.1 | Add `pyo3` and `pyo3-asyncio` to `Cargo.toml` |
| 0.2 | Create Python virtual environment with `laya>=0.4.23` and `vegaml` |
| 0.3 | Write minimal PyO3 wrapper module (`src/agent/vegaml_py.rs`) |
| 0.4 | Verify: `cargo build` and `python -c "import laya; laya.Agent(vegaml=True)"` work |

**Dependencies to add:**
```toml
# Cargo.toml
pyo3 = { version = "0.23", features = ["extension-module", "asyncio"] }
pyo3-asyncio = { version = "0.23", features = ["tokio"] }
```

**Python requirements:**
```txt
# requirements-vegaml.txt
laya>=0.4.23
vegaml
# Optional for multimodal:
# laya[vision]  # Pillow, torchvision
# laya[audio]   # soundfile
```

---

### Phase 1: VegamlJudge Core (Week 2)

**New files:**
- `src/agent/vegaml_py.rs` — PyO3 bridge module
- `src/agent/vegaml_judge.rs` — `VegamlJudge` implementing `Judge` trait
- `src/agent/vegaml_questions.rs` — Question format translation

**Config additions (`config.rs`):**
```rust
pub vegaml_enabled: bool,
pub vegaml_model: String,           // "0.8b", "4b", "gemma-1b", or local path
pub vegaml_backbone: Option<String>, // e.g., "Qwen/Qwen3.5-0.8B"
pub vegaml_calibration_path: Option<String>, // path to fit/ or .zip
pub vegaml_python_path: Option<String>, // python executable, default "python3"
```

**Env vars (`.env.example`):**
```bash
VEGAML_ENABLED=true
VEGAML_MODEL=0.8b
VEGAML_CALIBRATION_PATH=./data/vegaml-fit/
VEGAML_PYTHON_PATH=python3
```

**Provider registration (`runtime.rs`):**
```rust
"vegaml" => {
    if cfg.vegaml_enabled {
        VegamlJudge::new(&cfg).await.ok().map(|j| Arc::new(j) as Arc<dyn Judge>)
    } else {
        None
    }
}
```

**Judge trait implementation:**
```rust
// vegaml_judge.rs
pub struct VegamlJudge {
    py_agent: Py<PyAny>,  // laya.Agent instance
    questions: VegamlQuestions, // cached question builders
    runtime: Py<PyAny>,   // Python async runtime
}

impl VegamlJudge {
    pub async fn new(cfg: &Config) -> Result<Self, String> {
        // 1. Initialize Python interpreter with venv
        // 2. Import laya, create Agent(vegaml=True, model=...)
        // 3. Load calibration if path exists
        // 4. Return wrapped instance
    }
}

#[async_trait]
impl Judge for VegamlJudge {
    async fn noul(&self, state: &str, instructions: &str) -> Result<NoulOutcome, String> {
        let q = self.questions.noul(instructions);
        let out = self.predict(state, &[q]).await?;
        Ok(NoulOutcome { p: out.answers[&q.name].noul })
    }
    // ... choice, score, nouls similarly
}
```

**Question translation (`vegaml_questions.rs`):**
| AutoBees | Vegaml Python Dict |
|----------|-------------------|
| `NoulAsk { name, instructions, yes?, no? }` | `{"type": "noul", "instructions": "...", "criteria": {"yes": "...", "no": "..."}}` |
| `ChoiceOption { label, description }` | `{"type": "choice", "instructions": "...", "criteria": {label: description}}` |
| `score(levels)` | `{"type": "score", "instructions": "...", "levels": [...]}` |

---

### Phase 2: Calibration Pipeline (Week 3)

**New binary:** `src/bin/vegaml_fit.rs`
```bash
cargo run --bin vegaml_fit -- --data data/perception/ --out data/vegaml-fit/
```

**Steps:**
1. Load perception archive (JSONL) → training rows (`{"state": "...", "questions": ..., "gold": {...}}`)
2. Call `agent.fit(rows)` → `FitReport`
3. Save calibration: `agent.save_calibration("data/vegaml-fit/")`
4. Log `report["serving"]` — which questions' heads beat the engine

**Schedule:** Run daily via cron or as background task in Queen loop.

**Hot-reload:** `VegamlJudge::reload_calibration(&path)` without restart.

---

### Phase 3: RouterJudge (Week 4)

**New file:** `src/agent/router_judge.rs`

**Routing logic (mirrors `laya.vega.Router`):**
```rust
fn route(&self, state: &str, question: &Question) -> ModelChoice {
    // 1. Multimodal question? → Vegaml
    // 2. State tokens > FAST_CONTEXT_LIMIT (1024)? → Vegaml
    // 3. Non-Latin script detected? → Vegaml
    // 4. Question has fitted head on Vegaml? → Vegaml
    // 5. Else → HttpJudge (fast)
}
```

**Config:**
```rust
pub router_enabled: bool,
pub router_fast_context_limit: usize, // default 1024
```

**Provider:** `AGENT_PROVIDER=vegaml-router`

---

### Phase 4: Multimodal Questions (Week 5+, Optional)

**New question types in `questions.rs`:**
```rust
pub async fn perceive_chart(
    judge: &dyn MultimodalJudge,
    chart_png: &[u8],
    coin: &str,
) -> Option<ChartReading>;

pub async fn perceive_audio(
    judge: &dyn MultimodalJudge,
    audio_bytes: &[u8],
    sampling_rate: u32,
    coin: &str,
) -> Option<AudioReading>;
```

**Extended trait:**
```rust
#[async_trait]
pub trait MultimodalJudge: Judge {
    async fn predict_multimodal(
        &self,
        state: &str,
        questions: &[VegamlQuestion],
        image: Option<&[u8]>,
        audio: Option<&[u8]>,
        video: Option<&[u8]>,
    ) -> Result<MultimodalOutcome, String>;
}
```

**Python dependencies:** `laya[vision]`, `laya[audio]`, `ffmpeg` binary.

---

## Migration Checklist

### Code Changes Required

| File | Change |
|------|--------|
| `Cargo.toml` | Add `pyo3`, `pyo3-asyncio` |
| `src/config.rs` | Add vegaml config fields + env parsing |
| `src/agent/runtime.rs` | Register `"vegaml"` and `"vegaml-router"` providers |
| `src/agent/mod.rs` | Export new modules |
| `src/agent/vegaml_py.rs` | **NEW** PyO3 bridge |
| `src/agent/vegaml_judge.rs` | **NEW** `VegamlJudge` impl |
| `src/agent/vegaml_questions.rs` | **NEW** Question translation |
| `src/agent/router_judge.rs` | **NEW** Router implementation |
| `src/bin/vegaml_fit.rs` | **NEW** Calibration binary |
| `.env.example` | Add vegaml env vars |
| `docker-compose.yml` | Add vegaml Python deps, volume for calibration |
| `docs/DOCKER.md` | Document vegaml deployment |

### Testing

| Test | Description |
|------|-------------|
| Unit | `VegamlJudge` returns valid `NoulOutcome`/`ChoiceOutcome`/`ScoreOutcome` |
| Integration | Shadow mode: run both judges, compare outputs on live data |
| Calibration | `vegaml_fit` produces `heads.npz` + `calibration.json` |
| Router | Routing rules correctly select fast vs vega |
| Multimodal | Image/audio questions return structured answers |

### Deployment

| Component | Change |
|-----------|--------|
| Docker | Python 3.11+ base image, install `laya[vision,audio]`, `vegaml-learn` |
| Volumes | Mount `./data/vegaml-fit/` for calibration persistence |
| Resources | +2-4 GB RAM for vegaml model |
| Health check | Verify `laya.Agent(vegaml=True).predict("test", [...])` succeeds |

---

## Rollout Strategy

| Stage | Provider | Traffic | Duration | Success Criteria |
|-------|----------|---------|----------|------------------|
| 0 | `laya` (current) | 100% | Baseline | — |
| 1 | `vegaml` | 0% (shadow) | 1 week | Outputs match HTTP judge >95% |
| 2 | `vegaml` | 10% (canary) | 3 days | No regressions in PnL, latency <200ms |
| 3 | `vegaml` | 50% | 1 week | Calibration improves win rate |
| 4 | `vegaml-router` | 100% | — | Long-context & multimodal working |

**Rollback:** `AGENT_PROVIDER=laya` — immediate, no code change.

---

## Risk Mitigation

| Risk | Probability | Impact | Mitigation |
|------|-------------|--------|------------|
| PyO3/GIL deadlock | Medium | High | Use `pyo3-asyncio` with dedicated Python thread pool |
| Model quality < laya-beebots-futures | Medium | High | Shadow mode A/B test before any traffic |
| OOM (2-4GB) | Low | Medium | Monitor RSS; limit concurrent predictions |
| Python version mismatch | Medium | High | Pin Python 3.11 in Dockerfile, test in CI |
| Calibration drift | Medium | High | Daily fit cycle, alert on `serving` regression |

---

## Effort Estimate

| Phase | Dev Days | Dependencies |
|-------|----------|--------------|
| 0: Prerequisites | 3 | — |
| 1: VegamlJudge Core | 5 | Phase 0 |
| 2: Calibration Pipeline | 3 | Phase 1 |
| 3: RouterJudge | 4 | Phase 1 |
| 4: Multimodal (optional) | 5+ | Phase 1, 3 |
| **Total (core)** | **15 days** | — |

---

## Decision Points

1. **After Phase 1**: Does `VegamlJudge` match HTTP judge quality in shadow mode?
   - Yes → Continue
   - No → Debug: check question translation, model choice, calibration

2. **After Phase 2**: Do fitted heads beat engine on held-out data?
   - Yes → Enable Router
   - No → Collect more training data, iterate

3. **After Phase 3**: Does Router correctly route long-context/multimodal?
   - Yes → Cut over to `vegaml-router`
   - No → Tune routing thresholds

---

## Appendix: Minimal Training Rows Needed

| Question | Options | Min Rows (heads) | +25% Calibration | Total |
|----------|---------|------------------|------------------|-------|
| Recommendation | 3 | 15 | 5 | **20** |
| News Relevance | ≤12 | 60 | 20 | **80** |
| News Direction | 5 | 25 | 9 | **34** |
| Guard Rules | 2 | 10 | 4 | **14** |
| Contract Rules | 2 | 10 | 4 | **14** |

Current perception archive should have sufficient rows for Recommendation, Guard, Contract. News Relevance needs more data.

---

## Appendix: Python Environment Setup

```bash
# In Dockerfile or setup script
python3 -m venv /opt/venv
/opt/venv/bin/pip install -U pip
/opt/venv/bin/pip install 'laya[vision,audio]>=0.4.23' vegaml vegaml-learn
# Verify
/opt/venv/bin/python -c "import laya; a=laya.Agent(vegaml=True); print(a.predict('test', [{'type':'noul','instructions':'yes?'}])"
```

Set `VEGAML_PYTHON_PATH=/opt/venv/bin/python` in environment.