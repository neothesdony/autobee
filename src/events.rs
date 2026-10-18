use serde::Serialize;
use tokio::sync::broadcast;

/// One SSE event emitted to the dashboard.
#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub kind: String,
    pub payload: serde_json::Value,
}

/// Broadcast bus shared by the loop and the HTTP server.
#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<Event>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self { tx }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.tx.subscribe()
    }

    /// Publish an event. No subscribers is not an error.
    pub fn publish(&self, kind: impl Into<String>, payload: serde_json::Value) {
        let _ = self.tx.send(Event {
            kind: kind.into(),
            payload,
        });
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(1024)
    }
}
