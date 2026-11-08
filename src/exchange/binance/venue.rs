use std::collections::HashMap;

use rust_decimal::Decimal;

use crate::agent::validate::VenueView;
use crate::exchange::binance::parse::Bracket;
use crate::exchange::types::{Instrument, Side};
use crate::ledger::Ledger;

/// Venue rules assembled from `exchangeInfo` + `leverageBracket`, plus the
/// current position sizes so `close`/`trim` can be checked.
#[derive(Debug, Clone, Default)]
pub struct BinanceVenue {
    pub instruments: HashMap<String, Instrument>,
    pub brackets: HashMap<String, Vec<Bracket>>,
    pub position_sizes: HashMap<String, Decimal>,
    pub position_sides: HashMap<String, Side>,
    pub position_qtys: HashMap<String, Decimal>,
}

impl BinanceVenue {
    pub fn new(instruments: Vec<Instrument>, brackets: HashMap<String, Vec<Bracket>>) -> Self {
        Self {
            instruments: instruments
                .into_iter()
                .map(|i| (i.symbol.clone(), i))
                .collect(),
            brackets,
            position_sizes: HashMap::new(),
            position_sides: HashMap::new(),
            position_qtys: HashMap::new(),
        }
    }

    #[must_use]
    pub fn with_ledger(mut self, ledger: &Ledger) -> Self {
        self.position_sizes = ledger
            .positions
            .iter()
            .map(|(symbol, pos)| (symbol.clone(), pos.qty.abs() * pos.entry))
            .collect();
        self.position_sides = ledger
            .positions
            .iter()
            .map(|(symbol, pos)| (symbol.clone(), pos.side))
            .collect();
        self.position_qtys = ledger
            .positions
            .iter()
            .map(|(symbol, pos)| (symbol.clone(), pos.qty.abs()))
            .collect();
        self
    }
}

impl VenueView for BinanceVenue {
    fn symbol_exists(&self, symbol: &str) -> bool {
        self.instruments.contains_key(symbol)
    }

    fn min_notional(&self, symbol: &str) -> Decimal {
        self.instruments
            .get(symbol)
            .map_or(Decimal::from(5), |i| i.min_notional)
    }

    fn bracket_max_leverage(&self, symbol: &str, notional: Decimal) -> f64 {
        self.brackets
            .get(symbol)
            .and_then(|tiers| {
                tiers
                    .iter()
                    .find(|b| notional >= b.floor && notional <= b.cap)
                    .or_else(|| tiers.last())
            })
            .map_or(20.0, |b| b.max_leverage)
    }

    fn lot_size(&self, symbol: &str) -> Decimal {
        self.instruments
            .get(symbol)
            .map_or(Decimal::new(1, 3), |i| i.lot_size)
    }

    fn tick_size(&self, symbol: &str) -> Decimal {
        self.instruments
            .get(symbol)
            .map_or(Decimal::new(1, 2), |i| i.tick_size)
    }

    fn position_qty(&self, symbol: &str) -> Decimal {
        self.position_qtys
            .get(symbol)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    /// The live venue reconciles against the venue, so there is no mark to
    /// read here: the entry price stands in until one is supplied.
    fn position_mark(&self, symbol: &str) -> Decimal {
        let qty = self
            .position_qtys
            .get(symbol)
            .copied()
            .unwrap_or(Decimal::ZERO);
        if qty.is_zero() {
            return Decimal::ZERO;
        }
        self.position_sizes
            .get(symbol)
            .map_or(Decimal::ZERO, |size| *size / qty)
    }

    fn position_side(&self, symbol: &str) -> Option<Side> {
        self.position_sides.get(symbol).copied()
    }
}
