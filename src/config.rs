use std::env;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("missing required environment variable: {0}")]
    Missing(&'static str),
    #[error("invalid value for {key}: {value}")]
    Invalid { key: &'static str, value: String },
}

#[derive(Debug, Clone)]
pub struct Config {
    pub exchange: String,
    pub margin_mode: String,
}

impl Config {
    #[allow(clippy::unnecessary_wraps)]
    pub fn from_env() -> Result<Self, ConfigError> {
        Ok(Self {
            exchange: env::var("EXCHANGE").unwrap_or_else(|_| "binance".into()),
            margin_mode: env::var("MARGIN_MODE").unwrap_or_else(|_| "isolated".into()),
        })
    }
}
