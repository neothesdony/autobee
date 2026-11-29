# Development Guide

## Prerequisites

- **Rust** 1.85+ (via `rustup`)
- **Python** 3.11+ with dev headers (for PyO3)
- **SQLite** development headers
- **NVIDIA GPU** + CUDA 12.1+ (for Laya GPU; CPU fallback works)
- **Docker** + **Docker Compose** (for containerized dev)

## Local Development Setup

### 1. Install Rust Toolchain

```bash
rustup install 1.85
rustup default 1.85
rustup component add rustfmt clippy
```

### 2. Install Python Dependencies

```bash
# System packages (Ubuntu/Debian)
sudo apt-get install python3.11-dev libpython3.11-dev pkg-config

# Python packages for Laya
pip install 'laya[vision,audio]>=0.4.23' Laya Laya-learn
```

### 3. Configure Environment

```bash
cp .env.example .env
# Edit .env for paper mode (defaults work)
```

### 4. Build

```bash
# Debug build (fast iteration)
cargo build

# Release build (production-like)
cargo build --release

# With custom job count (default: 2)
CARGO_BUILD_JOBS=4 cargo build --release
```

### 5. Run

```bash
# Debug
cargo run

# Release
cargo run --release

# With custom config
MODE=paper AGENT_ENABLED=true cargo run --release
```

## Code Style & Quality

### Formatting

```bash
cargo fmt --all
```

### Linting

```bash
# All warnings as errors (CI standard)
cargo clippy --all-targets --all-features -- -D warnings

# With pedantic clippy (as configured in Cargo.toml)
cargo clippy --all-targets --all-features
```

### Pre-commit (Optional)

```bash
# Install husky + lint-staged equivalent
cargo install cargo-husky
cargo husky install
```

## Testing

### Unit + Integration Tests

```bash
# All tests
cargo test --lib

# Specific module
cargo test --lib agent::loop
cargo test --lib agent::guard
cargo test --lib agent::execute
cargo test --lib agent::validate
cargo test --lib agent::book
cargo test --lib agent::evolution
cargo test --lib agent::perception
cargo test --lib agent::reconciler
cargo test --lib agent::perception_gate
cargo test --lib agent::promotion_gate
cargo test --lib config
cargo test --lib server
cargo test --lib ledger
cargo test --lib market

# With output
cargo test --lib -- --nocapture

# Filter by name
cargo test --lib -- guard_tick
```

### Test Fakes

Tests use fakes to avoid venue/LLM calls:

| Fake | Purpose |
|------|---------|
| `NoOpReconciler` | Paper mode reconciler (always returns true) |
| `InMemLedgerStore` | Lock-free ledger for deterministic tests |
| `DeterministicPerceptionGate` | Arithmetic-based gate (ADR-0007) |
| `FakeJudge` | Returns canned perception responses |
| `PaperExecutionEngine` | Identical book rules as live (ADR-0006) |
| `HoldMaker` | DecisionMaker that always holds |

### Writing Tests

```rust
// In the module under test (e.g., agent/loop.rs)
#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::memory::Memory;
    use crate::ledger::Ledger;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    #[tokio::test]
    async fn test_specific_behavior() {
        // Arrange
        let memory = Arc::new(Memory::in_memory().unwrap());
        let ledger = Arc::new(RwLock::new(Ledger::default()));
        
        // Act
        let result = function_under_test(&memory, &ledger).await;
        
        // Assert
        assert_eq!(result, expected);
    }
}
```

## Project Structure Conventions

### Module Organization

```
src/agent/
├── module_name.rs      # Main implementation
├── module_name.rs      # Tests at bottom (cfg(test))
└── tests/              # Integration tests (if complex)
    └── module_name.rs
```

### Naming Conventions

| Element | Convention | Example |
|---------|------------|---------|
| Modules | `snake_case` | `perception_state` |
| Structs | `PascalCase` | `QueenDecision` |
| Enums | `PascalCase` | `BootOutcome` |
| Traits | `PascalCase` | `DecisionMaker` |
| Functions | `snake_case` | `build_judge` |
| Constants | `SCREAMING_SNAKE` | `MAX_LEVERAGE` |
| Type aliases | `PascalCase` | `Decimal` |
| Features | `kebab-case` | `rustls-tls` |

### Error Handling

- **Public APIs**: `Result<T, Error>` with `thiserror` derive
- **Internal**: `anyhow::Result` for context
- **Unwrap**: Only in tests or after explicit validation
- **Panic**: Never in production code (supervisor catches cycle panics)

### Async Patterns

```rust
// Prefer async-trait for trait methods
#[async_trait]
impl DecisionMaker for BrainMaker {
    async fn decide(&self, ctx: &ToolCtx<'_>) -> QueenDecision { ... }
}

// Use tokio::sync for shared state
use tokio::sync::{RwLock, Mutex, broadcast, Notify, watch};

// Avoid blocking in async context
// BAD: std::fs::read_to_string(path)
// GOOD: tokio::fs::read_to_string(path).await
```

## Adding Features

### 1. New Perception Provider

**Files to modify**:
1. `src/agent/perception.rs` — Implement `Judge` trait
2. `src/agent/runtime.rs` — Add case in `build_judge()`
3. `src/config.rs` — Add env vars + validation
4. `docker-compose.yml` — Add env vars for container

**Example `Judge` impl**:
```rust
// src/agent/perception.rs
#[async_trait]
impl Judge for MyProviderJudge {
    async fn choice(
        &self,
        state: &PerceptionState,
        options: &[OptionLabel],
    ) -> Result<ChoiceResult, JudgeError> {
        // Call your model, return label + confidence
    }
}
```

### 2. New Deep Model Provider

If OpenAI-compatible:
```bash
# .env
AGENT_DEEP_PROVIDER=other
AGENT_DEEP_API_BASE=https://your-api.com/v1
AGENT_DEEP_API_KEY=your-key
AGENT_DEEP_MODEL=your-model
```

For custom auth, extend `HttpChat` in `src/agent/brain.rs`.

### 3. New Tool for Queen

1. Add variant to `ToolName` in `src/agent/tools.rs`
2. Implement handler in `ToolCtx` (same file)
3. Add to `BrainMaker` tool list in `runtime.rs`
4. Update system prompt in `runtime.rs` if tool needs explanation

### 4. New Validation Rule

1. Add check in `validate.rs`:
   ```rust
   // Schema validation (fast, no venue calls)
   if action.action == "invalid" {
       return Err(CodeVeto { coin, reason: "unknown_action" });
   }
   
   // Physical validation (needs venue/ledger)
   if stop_on_wrong_side(&action, &position) {
       return Err(CodeVeto { coin, reason: "stop_wrong_side" });
   }
   ```
2. Return `CodeVeto` with stable reason code
3. Add test in `tests/validate.rs`

### 5. New Guard Action

1. Add logic in `guard.rs` → `Guard::run_tick()`
2. Use `exec.place_close()` for venue orders
3. Record to archive via `archive.append_guard()`
4. Add test in `tests/guard.rs`

## Debugging

### Logs

```bash
# Structured JSON logs
RUST_LOG=info cargo run --release 2>&1 | jq .

# Debug brain (prompts, responses, tool calls)
RUST_LOG=info,autobees::brain=debug cargo run --release

# Debug specific module
RUST_LOG=info,autobees::agent::loop=debug cargo run --release
```

### Common Issues

| Issue | Debug Approach |
|-------|----------------|
| Queen returns invalid JSON | `RUST_LOG=debug,autobees::brain=debug` → check prompt/response |
| Perception gate vetoes everything | Check `AGENT_PERCEPTION_GATE`; run `eval_judgments` binary |
| No trades in paper | Check spend cap (`AGENT_DAILY_USD_CAP`), token prices |
| Live boot fails | Check `LIVE_ACK`, `AGENT_LIVE_ACK`, Binance credentials |
| Vegaml fails to load | Check `VEGAML_PYTHON_PATH`, calibration files exist |
| Database locked | Ensure single engine instance; check `PUID:PGID` |

### Binaries for Debugging

```bash
# Evaluate perception judge against dataset
cargo run --release --bin eval_judgments

# Probe venue connectivity
cargo run --release --bin probe

# Parity check (paper vs live execution)
cargo run --release --bin parity

# Playbook management
cargo run --release --bin playbook --help

# Flow study
cargo run --release --bin flow_study

# Export perception data
cargo run --release --bin export_perception
```

## Continuous Integration

### GitHub Actions / GitLab CI Example

```yaml
# .github/workflows/ci.yml
name: CI
on: [push, pull_request]
jobs:
  test:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - name: Install Rust
        uses: dtolnay/rust-toolchain@stable
        with:
          components: rustfmt, clippy
      - name: Cache cargo
        uses: actions/cache@v4
        with:
          path: |
            ~/.cargo/bin
            ~/.cargo/registry/index
            ~/.cargo/registry/cache
            target
          key: ${{ runner.os }}-cargo-${{ hashFiles('**/Cargo.lock') }}
      - name: Check fmt
        run: cargo fmt --all -- --check
      - name: Clippy
        run: cargo clippy --all-targets --all-features -- -D warnings
      - name: Test
        run: cargo test --lib
        env:
          MODE: paper
          AGENT_ENABLED: true
          AGENT_DEEP_PROVIDER: none
          AGENT_PROVIDER: none
```

### Test Matrix

| Config | Purpose |
|--------|---------|
| `AGENT_DEEP_PROVIDER=none` | Tests without deep model (HoldMaker) |
| `AGENT_PROVIDER=none` | Tests without perception (DeterministicPerceptionGate) |
| `MODE=paper` | Default test mode |
| `AGENT_TRACE=false` | Disable trace archive in CI |

## Performance Profiling

```bash
# CPU profiling (perf)
perf record --call-graph=dwarf cargo run --release
perf report

# Memory profiling (heaptrack)
heaptrack cargo run --release
heaptrack_gui heaptrack.autobees.*.gz

# Flamegraph
cargo install flamegraph
cargo flamegraph --bin autobees
```

## Common Tasks

### Regenerate Vegaml Calibration

```bash
# Requires GPU, runs in kaggle container
cd kaggle
./run_Laya_fit.sh
# Outputs to data/Laya-fit/
```

### Update Playbook

```bash
# Via CLI binary
cargo run --release --bin playbook export 7

# Or edit docs/playbook/v7.md directly, then restart engine
```

### Database Inspection

```bash
# Open SQLite
sqlite3 data/autobees.sqlite

# Useful queries
.tables
SELECT * FROM journal ORDER BY created_at DESC LIMIT 20;
SELECT * FROM calibration ORDER BY created_at DESC LIMIT 20;
SELECT * FROM playbook_version;
SELECT * FROM thesis;
```

### Reset Paper Ledger

```bash
# Stop engine, then:
rm data/autobees.sqlite
# Restart engine → fresh paper ledger at AUTOBEES_START_CASH
```

## Release Process

1. Update version in `Cargo.toml`
2. Update `CHANGELOG.md` (if exists)
3. Tag release: `git tag v0.x.x`
4. Build release artifacts: `cargo build --release`
5. Docker: `docker compose build && docker tag autobees-engine:local your-registry/autobees:v0.x.x`
6. Push images and deploy

## Useful Commands Reference

```bash
# Format
cargo fmt --all

# Lint
cargo clippy --all-targets --all-features -- -D warnings

# Test all
cargo test --lib

# Test specific
cargo test --lib agent::loop -- --nocapture

# Build release
cargo build --release

# Run release
cargo run --release

# Check deps
cargo tree -d  # Duplicates
cargo outdated  # Requires cargo-outdated

# Docs
cargo doc --open

# Clean
cargo clean
```