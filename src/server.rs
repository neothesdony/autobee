use std::convert::Infallible;
use std::sync::Arc;

use axum::extract::State;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::routing::get;
use axum::{Json, Router};
use tokio::sync::RwLock;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;

use crate::events::EventBus;
use crate::snapshot::Snapshot;

#[derive(Clone)]
pub struct AppState {
    pub snapshot: Arc<RwLock<Snapshot>>,
    pub bus: EventBus,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/snapshot", get(snapshot))
        .route("/events", get(events))
        .with_state(state)
}

async fn health() -> &'static str {
    "ok"
}

async fn snapshot(State(state): State<AppState>) -> Json<Snapshot> {
    Json(state.snapshot.read().await.clone())
}

async fn events(
    State(state): State<AppState>,
) -> Sse<impl tokio_stream::Stream<Item = Result<SseEvent, Infallible>>> {
    let rx = state.bus.subscribe();
    // Open the stream immediately so the dashboard's `live` dot does not wait
    // for the first Queen event or the 15s keep-alive.
    let hello = tokio_stream::once(Ok::<_, Infallible>(
        SseEvent::default().comment("connected"),
    ));
    let stream = BroadcastStream::new(rx).map(|msg| {
        let event = match msg {
            Ok(event) => event,
            Err(err) => crate::events::Event {
                kind: "lag".into(),
                payload: serde_json::json!({ "error": err.to_string() }),
            },
        };
        let data = serde_json::to_string(&event.payload).unwrap_or_else(|_| "{}".into());
        Ok(SseEvent::default().event(event.kind).data(data))
    });
    Sse::new(hello.chain(stream)).keep_alive(KeepAlive::default())
}
