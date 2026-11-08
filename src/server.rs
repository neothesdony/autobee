use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use tokio::sync::RwLock;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;

use crate::events::EventBus;
use crate::snapshot::Snapshot;

/// The owner's handles into the running engine.
///
/// The server only flips a flag and rings a bell; the loop is what acts on
/// them. That keeps the control surface from being able to reach into the
/// money path directly.
#[derive(Clone)]
pub struct Control {
    pub paused: Arc<AtomicBool>,
    pub flatten: Arc<tokio::sync::Notify>,
}

#[derive(Clone)]
pub struct AppState {
    pub snapshot: Arc<RwLock<Snapshot>>,
    pub bus: EventBus,
    pub control: Option<Control>,
    /// Bearer token for the control routes. `None` disables the surface.
    pub token: Option<String>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/snapshot", get(snapshot))
        .route("/events", get(events))
        .route("/control/pause", post(pause))
        .route("/control/resume", post(resume))
        .route("/control/flatten", post(flatten))
        .with_state(state)
}

async fn health() -> &'static str {
    "ok"
}

async fn snapshot(State(state): State<AppState>) -> Json<Snapshot> {
    Json(state.snapshot.read().await.clone())
}

/// The control routes are authenticated by a bearer token and refuse to work
/// at all when no token is configured. A live account must never be
/// flattenable by anyone who can reach the port.
fn authorized(state: &AppState, headers: &HeaderMap) -> Result<(), (StatusCode, &'static str)> {
    let Some(token) = state.token.as_deref().filter(|t| !t.is_empty()) else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "control disabled: set CONTROL_TOKEN to enable",
        ));
    };
    let presented = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    if presented == Some(token) {
        Ok(())
    } else {
        Err((StatusCode::UNAUTHORIZED, "bad token"))
    }
}

fn handle<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
) -> Result<&'a Control, (StatusCode, &'static str)> {
    authorized(state, headers)?;
    state
        .control
        .as_ref()
        .ok_or((StatusCode::SERVICE_UNAVAILABLE, "no engine running"))
}

async fn pause(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, &'static str)> {
    let control = handle(&state, &headers)?;
    control.paused.store(true, Ordering::Relaxed);
    tracing::debug!("owner paused the engine");
    // Reflect it on the board immediately: waiting for the next loop tick
    // would show "running" for up to a tick after the operator paused it.
    state.snapshot.write().await.paused = true;
    state.bus.publish(
        "control",
        serde_json::json!({ "action": "pause", "paused": true }),
    );
    Ok(Json(serde_json::json!({ "paused": true })))
}

async fn resume(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, &'static str)> {
    let control = handle(&state, &headers)?;
    control.paused.store(false, Ordering::Relaxed);
    tracing::debug!("owner resumed the engine");
    state.snapshot.write().await.paused = false;
    state.bus.publish(
        "control",
        serde_json::json!({ "action": "resume", "paused": false }),
    );
    Ok(Json(serde_json::json!({ "paused": false })))
}

async fn flatten(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, &'static str)> {
    let control = handle(&state, &headers)?;
    // Flattening is a pause too: nothing new opens while the book is being
    // closed, and nothing reopens until the owner resumes.
    control.paused.store(true, Ordering::Relaxed);
    tracing::debug!("owner requested a flatten");
    state.snapshot.write().await.paused = true;
    control.flatten.notify_one();
    state.bus.publish(
        "control",
        serde_json::json!({ "action": "flatten", "paused": true }),
    );
    Ok(Json(
        serde_json::json!({ "flatten": "requested", "paused": true }),
    ))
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

#[cfg(test)]
mod tests {
    use super::{AppState, Control, pause, resume};
    use crate::events::EventBus;
    use crate::snapshot::Snapshot;
    use axum::extract::State;
    use axum::http::{HeaderMap, HeaderValue, StatusCode};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::RwLock;

    fn state(token: Option<&str>) -> AppState {
        AppState {
            snapshot: Arc::new(RwLock::new(Snapshot::default())),
            bus: EventBus::default(),
            control: Some(Control {
                paused: Arc::new(AtomicBool::new(false)),
                flatten: Arc::new(tokio::sync::Notify::new()),
            }),
            token: token.map(ToString::to_string),
        }
    }

    fn bearer(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {value}")).unwrap(),
        );
        headers
    }

    #[tokio::test]
    async fn control_without_a_token_is_disabled() {
        let error = pause(State(state(None)), HeaderMap::new())
            .await
            .unwrap_err();
        assert_eq!(error.0, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn control_needs_the_bearer_token() {
        let error = pause(State(state(Some("secret"))), HeaderMap::new())
            .await
            .unwrap_err();
        assert_eq!(error.0, StatusCode::UNAUTHORIZED);

        let error = pause(State(state(Some("secret"))), bearer("wrong"))
            .await
            .unwrap_err();
        assert_eq!(error.0, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn a_valid_token_pauses_and_resumes_the_engine() {
        let state = state(Some("secret"));
        let paused = state.control.clone().unwrap().paused.clone();
        let response = pause(State(state.clone()), bearer("secret")).await.unwrap();
        assert_eq!(response.0["paused"], serde_json::json!(true));
        assert!(paused.load(Ordering::Relaxed));

        let _ = resume(State(state), bearer("secret")).await.unwrap();
        assert!(!paused.load(Ordering::Relaxed));
    }
}
