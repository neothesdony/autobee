//! LedgerStore: trait for ledger access — enables in-memory fakes for tests
//! and clean separation between live (RwLock) and replay (InMem) ledgers.

use std::collections::HashMap;
use std::sync::Arc;

use rust_decimal::Decimal;
use tokio::sync::RwLock;

use crate::exchange::types::Fill;
use crate::ledger::{Ledger, Position, ProtectionChange};

/// Trait for ledger storage — the seam between execution logic and ledger implementation.
#[async_trait::async_trait]
pub trait LedgerStore: Send + Sync {
    /// Get all positions.
    async fn positions(&self) -> HashMap<String, Position>;

    /// Get a single position by symbol.
    async fn position(&self, symbol: &str) -> Option<Position>;

    /// Get the current cash balance.
    async fn cash(&self) -> Decimal;

    /// Apply a fill to the ledger.
    async fn apply_fill(&self, fill: &Fill);

    /// Update a position's protective levels.
    /// Returns None if the symbol has no open position.
    async fn set_protection(
        &self,
        symbol: &str,
        stop_px: Option<Decimal>,
        take_profit_px: Option<Decimal>,
    ) -> Option<ProtectionChange>;

    /// Calculate equity given current marks.
    async fn equity(&self, marks: &HashMap<String, Decimal>) -> Decimal;

    /// Calculate free margin given current marks.
    async fn free_margin(&self, marks: &HashMap<String, Decimal>) -> Decimal;

    /// Get the margin used by open positions.
    async fn margin_used(&self) -> Decimal;
}

/// Live ledger store backed by `Arc<RwLock<Ledger>>`.
pub struct RwLockLedgerStore {
    inner: Arc<RwLock<Ledger>>,
}

impl RwLockLedgerStore {
    pub fn new(ledger: Arc<RwLock<Ledger>>) -> Self {
        Self { inner: ledger }
    }
}

#[async_trait::async_trait]
impl LedgerStore for RwLockLedgerStore {
    async fn positions(&self) -> HashMap<String, Position> {
        self.inner.read().await.positions.clone()
    }

    async fn position(&self, symbol: &str) -> Option<Position> {
        self.inner.read().await.positions.get(symbol).cloned()
    }

    async fn cash(&self) -> Decimal {
        self.inner.read().await.cash
    }

    async fn apply_fill(&self, fill: &Fill) {
        self.inner.write().await.apply_fill(fill);
    }

    async fn set_protection(
        &self,
        symbol: &str,
        stop_px: Option<Decimal>,
        take_profit_px: Option<Decimal>,
    ) -> Option<ProtectionChange> {
        self.inner.write().await.set_protection(symbol, stop_px, take_profit_px)
    }

    async fn equity(&self, marks: &HashMap<String, Decimal>) -> Decimal {
        self.inner.read().await.equity(marks)
    }

    async fn free_margin(&self, marks: &HashMap<String, Decimal>) -> Decimal {
        self.inner.read().await.free_margin(marks)
    }

    async fn margin_used(&self) -> Decimal {
        self.inner.read().await.margin_used
    }
}

/// In-memory ledger store for tests — no locks, deterministic.
pub struct InMemLedgerStore {
    inner: RwLock<Ledger>,
}

impl InMemLedgerStore {
    pub fn new(ledger: Ledger) -> Self {
        Self {
            inner: RwLock::new(ledger),
        }
    }

    pub fn default() -> Self {
        Self::new(Ledger::default())
    }
}

#[async_trait::async_trait]
impl LedgerStore for InMemLedgerStore {
    async fn positions(&self) -> HashMap<String, Position> {
        self.inner.read().await.positions.clone()
    }

    async fn position(&self, symbol: &str) -> Option<Position> {
        self.inner.read().await.positions.get(symbol).cloned()
    }

    async fn cash(&self) -> Decimal {
        self.inner.read().await.cash
    }

    async fn apply_fill(&self, fill: &Fill) {
        self.inner.write().await.apply_fill(fill);
    }

    async fn set_protection(
        &self,
        symbol: &str,
        stop_px: Option<Decimal>,
        take_profit_px: Option<Decimal>,
    ) -> Option<ProtectionChange> {
        self.inner.write().await.set_protection(symbol, stop_px, take_profit_px)
    }

    async fn equity(&self, marks: &HashMap<String, Decimal>) -> Decimal {
        self.inner.read().await.equity(marks)
    }

    async fn free_margin(&self, marks: &HashMap<String, Decimal>) -> Decimal {
        self.inner.read().await.free_margin(marks)
    }

    async fn margin_used(&self) -> Decimal {
        self.inner.read().await.margin_used
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::types::{Fill, Side};

    #[tokio::test]
    async fn inmem_ledger_store_basic_ops() {
        let store = InMemLedgerStore::default();
        
        // Apply a fill
        let fill = Fill {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            price: Decimal::from(100),
            fee: Decimal::from(4),
            leverage: 2.0,
        };
        store.apply_fill(&fill).await;
        
        // Check position
        let pos = store.position("BTCUSDT").await.unwrap();
        assert_eq!(pos.qty, Decimal::ONE);
        assert_eq!(pos.side, Side::Long);
        assert_eq!(pos.entry, Decimal::from(100));
        
        // Check cash (fee deducted)
        let cash = store.cash().await;
        assert_eq!(cash, Decimal::ZERO - Decimal::from(4)); // starting cash is 0, minus fee
        
        // Check positions map
        let positions = store.positions().await;
        assert_eq!(positions.len(), 1);
    }

    #[tokio::test]
    async fn inmem_ledger_store_protection() {
        let store = InMemLedgerStore::default();
        
        let fill = Fill {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            price: Decimal::from(100),
            fee: Decimal::ZERO,
            leverage: 2.0,
        };
        store.apply_fill(&fill).await;
        
        // Set protection
        let change = store.set_protection("BTCUSDT", Some(Decimal::from(95)), Some(Decimal::from(110))).await.unwrap();
        assert!(change.changed);
        assert_eq!(change.old_stop, None);
        assert_eq!(change.old_take_profit, None);
        
        // Verify
        let pos = store.position("BTCUSDT").await.unwrap();
        assert_eq!(pos.stop_px, Some(Decimal::from(95)));
        assert_eq!(pos.take_profit_px, Some(Decimal::from(110)));
        
        // Set again - should return no change
        let change = store.set_protection("BTCUSDT", Some(Decimal::from(95)), Some(Decimal::from(110))).await.unwrap();
        assert!(!change.changed);
    }

    #[tokio::test]
    async fn inmem_ledger_store_equity() {
        let store = InMemLedgerStore::default();
        
        let fill = Fill {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            price: Decimal::from(100),
            fee: Decimal::ZERO,
            leverage: 2.0,
        };
        store.apply_fill(&fill).await;
        
        let mut marks = HashMap::new();
        marks.insert("BTCUSDT".into(), Decimal::from(105));
        
        let equity = store.equity(&marks).await;
        // cash (0) + unrealized (105 - 100) * 1 = 5
        assert_eq!(equity, Decimal::from(5));
        
        let free_margin = store.free_margin(&marks).await;
        // equity (5) - margin_used (100/2 = 50) = -45
        assert_eq!(free_margin, Decimal::from(5) - Decimal::from(50));
    }

    #[tokio::test]
    async fn rwlock_ledger_store_works() {
        let ledger = Arc::new(RwLock::new(Ledger::default()));
        let store = RwLockLedgerStore::new(ledger.clone());
        
        let fill = Fill {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            price: Decimal::from(100),
            fee: Decimal::ZERO,
            leverage: 2.0,
        };
        store.apply_fill(&fill).await;
        
        // Verify through the store
        let pos = store.position("BTCUSDT").await.unwrap();
        assert_eq!(pos.qty, Decimal::ONE);
    }
}