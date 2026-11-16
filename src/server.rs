use std::convert::Infallible;
use std::path::PathBuf;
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

use crate::agent::evolution::ShadowWindow;
use crate::agent::memory::{Memory, Playbook, export_playbook};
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

/// The owner's decision surface for a proposed playbook. Activating one and
/// writing its audit row is SQLite plus file I/O; it never touches the order
/// path.
#[derive(Clone)]
pub struct PlaybookControl {
    pub memory: Arc<Memory>,
    pub export_dir: PathBuf,
    /// The running engine's window, so approving its candidate abandons it
    /// immediately instead of waiting for the next decision cycle.
    pub shadow: Option<Arc<tokio::sync::Mutex<Option<ShadowWindow>>>>,
}

#[derive(Clone)]
pub struct AppState {
    pub snapshot: Arc<RwLock<Snapshot>>,
    pub bus: EventBus,
    pub control: Option<Control>,
    /// Present only when an engine is running and can activate a version.
    pub playbooks: Option<PlaybookControl>,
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
        .route("/control/playbook/approve", post(approve))
        .route("/control/playbook/reject", post(reject))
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

#[derive(serde::Deserialize)]
struct ApproveBody {
    version: i64,
}

#[derive(serde::Deserialize)]
struct RejectBody {
    version: i64,
    #[serde(default)]
    reason: Option<String>,
}

fn playbook_guard<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
) -> Result<&'a PlaybookControl, (StatusCode, String)> {
    authorized(state, headers).map_err(|(code, message)| (code, message.to_string()))?;
    if state.control.is_none() {
        return Err((StatusCode::SERVICE_UNAVAILABLE, "no engine running".into()));
    }
    state
        .playbooks
        .as_ref()
        .ok_or((StatusCode::SERVICE_UNAVAILABLE, "no engine running".into()))
}

/// Only a newer inactive version is actionable, and only while its review has
/// not already been refused or superseded. A missing review row is allowed:
/// the analysis is advice, and a failed review must not trap a proposal.
fn decide_target(
    control: &PlaybookControl,
    version: i64,
) -> Result<Playbook, (StatusCode, String)> {
    let playbook = control
        .memory
        .playbook_versions()
        .map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
        .into_iter()
        .find(|playbook| playbook.version == version)
        .ok_or((StatusCode::NOT_FOUND, format!("no playbook v{version}")))?;
    let current = control
        .memory
        .current_playbook()
        .map_or(0, |playbook| playbook.version);
    if playbook.active || version <= current {
        return Err((
            StatusCode::CONFLICT,
            format!("v{version} is not a newer, inactive proposal"),
        ));
    }
    if let Ok(Some(review)) = control.memory.playbook_review(version) {
        if review.status == "rejected" || review.status == "superseded" {
            return Err((
                StatusCode::CONFLICT,
                format!("v{version} was already {}", review.status),
            ));
        }
    }
    Ok(playbook)
}

async fn republish_snapshot(state: &AppState) {
    let snapshot = state.snapshot.read().await.clone();
    state.bus.publish(
        "snapshot",
        serde_json::to_value(snapshot).unwrap_or_default(),
    );
}

fn pending_view(control: &PlaybookControl) -> Option<crate::snapshot::PlaybookReviewView> {
    control
        .memory
        .pending_playbook_review()
        .ok()
        .flatten()
        .map(|pending| crate::snapshot::PlaybookReviewView::from(&pending))
}

async fn approve(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ApproveBody>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let control = playbook_guard(&state, &headers)?;
    let playbook = decide_target(control, body.version)?;

    control
        .memory
        .activate_playbook(body.version, "owner", "owner approved after review")
        .map_err(|err| (StatusCode::CONFLICT, err.to_string()))?;
    if let Some(shadow) = &control.shadow {
        *shadow.lock().await = None;
    }
    if let Err(err) = export_playbook(body.version, &playbook.body, &control.export_dir) {
        // The activation is durable and the audit row is written. A missing
        // tracked copy is worth a warning, not a rollback.
        tracing::warn!(version = body.version, error = %err, "playbook export failed");
    }
    if let Err(err) = control
        .memory
        .set_playbook_review_status(body.version, "approved")
    {
        tracing::warn!(version = body.version, error = %err, "review status not updated");
    }
    if let Err(err) = control.memory.supersede_playbook_reviews(body.version) {
        tracing::warn!(version = body.version, error = %err, "stale reviews not superseded");
    }

    {
        let mut snapshot = state.snapshot.write().await;
        // The board must not wait for the loop's next refresh to show the new
        // active body and drop the decision strip.
        snapshot.playbook_version = playbook.version;
        snapshot.playbook_reason.clone_from(&playbook.reason);
        snapshot.playbook_body.clone_from(&playbook.body);
        snapshot.pending_playbook = pending_view(control);
    }
    tracing::debug!(version = body.version, "owner approved a playbook");
    state.bus.publish(
        "playbook_change",
        serde_json::json!({
            "status": "approved",
            "version": body.version,
            "actor": "owner",
        }),
    );
    republish_snapshot(&state).await;
    Ok(Json(serde_json::json!({ "active": body.version })))
}

async fn reject(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<RejectBody>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let control = playbook_guard(&state, &headers)?;
    decide_target(control, body.version)?;
    let reason = body
        .reason
        .filter(|reason| !reason.trim().is_empty())
        .unwrap_or_else(|| "rejected without a reason".to_string());

    control
        .memory
        .record_playbook_rejection(body.version, "owner", &reason)
        .map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
    if let Err(err) = control
        .memory
        .set_playbook_review_status(body.version, "rejected")
    {
        tracing::warn!(version = body.version, error = %err, "review status not updated");
    }

    {
        let mut snapshot = state.snapshot.write().await;
        snapshot.pending_playbook = pending_view(control);
    }
    tracing::debug!(version = body.version, "owner rejected a playbook");
    state.bus.publish(
        "playbook_change",
        serde_json::json!({
            "status": "rejected",
            "version": body.version,
            "actor": "owner",
            "reason": reason,
        }),
    );
    republish_snapshot(&state).await;
    Ok(Json(serde_json::json!({ "rejected": body.version })))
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
    use super::{
        AppState, ApproveBody, Control, PlaybookControl, RejectBody, approve, pause, reject, resume,
    };
    use crate::agent::memory::{Memory, Playbook, PlaybookReview};
    use crate::events::EventBus;
    use crate::snapshot::Snapshot;
    use axum::Json;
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
            playbooks: None,
            token: token.map(ToString::to_string),
        }
    }

    const ACTIVE: &str = include_str!("../docs/playbook/v7.md");
    const CANDIDATE: &str = include_str!("../data/playbook/v8.md");

    fn book(marker: &str) -> String {
        format!(
            "## edge_thesis\n{marker}\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n"
        )
    }

    fn seeded(version: i64) -> Arc<Memory> {
        let memory = Arc::new(Memory::in_memory().unwrap());
        memory
            .save_playbook_version(&Playbook {
                version: 7,
                body: ACTIVE.into(),
                reason: "owner seed".into(),
                created: 0,
                active: true,
            })
            .unwrap();
        memory
            .save_playbook_version(&Playbook {
                version,
                body: CANDIDATE.into(),
                reason: "queen proposal at cadence".into(),
                created: 1_760_000_000,
                active: false,
            })
            .unwrap();
        memory
    }

    fn with_playbooks(memory: Arc<Memory>, token: Option<&str>) -> AppState {
        let mut state = state(token);
        state.playbooks = Some(PlaybookControl {
            memory,
            export_dir: tempfile::tempdir().unwrap().path().to_path_buf(),
            shadow: None,
        });
        state
    }

    fn review(version: i64, status: &str) -> PlaybookReview {
        PlaybookReview {
            version,
            ts: 1,
            model: "stub".into(),
            verdict: "reject".into(),
            summary: "cuts a guard".into(),
            diff: "{}".into(),
            findings: "[]".into(),
            tape_ts: 0,
            status: status.into(),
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

    #[tokio::test]
    async fn approve_needs_the_token() {
        let memory = seeded(8);
        let state = with_playbooks(memory, Some("secret"));
        let error = approve(
            State(state.clone()),
            HeaderMap::new(),
            Json(ApproveBody { version: 8 }),
        )
        .await
        .unwrap_err();
        assert_eq!(error.0, StatusCode::UNAUTHORIZED);

        let error = approve(
            State(state),
            bearer("wrong"),
            Json(ApproveBody { version: 8 }),
        )
        .await
        .unwrap_err();
        assert_eq!(error.0, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn control_is_disabled_without_a_token_or_playbooks() {
        let memory = seeded(8);
        let error = approve(
            State(with_playbooks(memory, None)),
            HeaderMap::new(),
            Json(ApproveBody { version: 8 }),
        )
        .await
        .unwrap_err();
        assert_eq!(error.0, StatusCode::SERVICE_UNAVAILABLE);

        let error = approve(
            State(state(Some("secret"))),
            bearer("secret"),
            Json(ApproveBody { version: 8 }),
        )
        .await
        .unwrap_err();
        assert_eq!(error.0, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn approving_an_active_or_older_version_is_conflict() {
        let memory = seeded(8);
        let state = with_playbooks(memory, Some("secret"));

        let active = approve(
            State(state.clone()),
            bearer("secret"),
            Json(ApproveBody { version: 7 }),
        )
        .await
        .unwrap_err();
        assert_eq!(active.0, StatusCode::CONFLICT);

        memory_put(&state, 6, book("older"));
        let older = approve(
            State(state),
            bearer("secret"),
            Json(ApproveBody { version: 6 }),
        )
        .await
        .unwrap_err();
        assert_eq!(older.0, StatusCode::CONFLICT);
    }

    fn memory_put(state: &AppState, version: i64, body: String) {
        state
            .playbooks
            .as_ref()
            .unwrap()
            .memory
            .save_playbook_version(&Playbook {
                version,
                body,
                reason: "test".into(),
                created: 0,
                active: false,
            })
            .unwrap();
    }

    #[tokio::test]
    async fn approving_a_rejected_or_superseded_review_is_conflict() {
        let memory = seeded(8);
        memory.save_playbook_review(&review(8, "rejected")).unwrap();
        let state = with_playbooks(memory, Some("secret"));
        let rejected = approve(
            State(state.clone()),
            bearer("secret"),
            Json(ApproveBody { version: 8 }),
        )
        .await
        .unwrap_err();
        assert_eq!(rejected.0, StatusCode::CONFLICT);

        state
            .playbooks
            .as_ref()
            .unwrap()
            .memory
            .set_playbook_review_status(8, "superseded")
            .unwrap();
        let superseded = approve(
            State(state),
            bearer("secret"),
            Json(ApproveBody { version: 8 }),
        )
        .await
        .unwrap_err();
        assert_eq!(superseded.0, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn approve_activates_exports_and_clears_the_board() {
        let memory = seeded(8);
        let dir = tempfile::tempdir().unwrap();
        let export_dir = dir.path().to_path_buf();
        std::mem::forget(dir);
        let control = PlaybookControl {
            memory: memory.clone(),
            export_dir: export_dir.clone(),
            shadow: None,
        };
        let mut state = state(Some("secret"));
        state.playbooks = Some(control);
        let pending = memory.pending_playbook_review().unwrap();
        assert!(pending.is_none(), "no review row yet");
        memory.save_playbook_review(&review(8, "pending")).unwrap();
        let view = crate::snapshot::PlaybookReviewView::from(
            &memory.pending_playbook_review().unwrap().unwrap(),
        );
        state.snapshot.write().await.pending_playbook = Some(view);
        let mut events = state.bus.subscribe();

        let response = approve(
            State(state.clone()),
            bearer("secret"),
            Json(ApproveBody { version: 8 }),
        )
        .await
        .unwrap();
        assert_eq!(response.0["active"], serde_json::json!(8));
        assert_eq!(memory.current_playbook().unwrap().version, 8);
        assert!(export_dir.join("v8.md").exists());
        assert!(state.snapshot.read().await.pending_playbook.is_none());
        assert_eq!(
            memory.playbook_review(8).unwrap().unwrap().status,
            "approved"
        );

        let mut change = false;
        let mut snapshot = false;
        while let Ok(event) = events.try_recv() {
            change |= event.kind == "playbook_change";
            snapshot |= event.kind == "snapshot";
        }
        assert!(change && snapshot);
    }

    #[tokio::test]
    async fn approving_a_candidate_abandons_its_open_shadow_window() {
        let memory = seeded(8);
        let dir = tempfile::tempdir().unwrap();
        let export_dir = dir.path().to_path_buf();
        std::mem::forget(dir);
        let shadow = Arc::new(tokio::sync::Mutex::new(Some(super::ShadowWindow::new(
            8,
            CANDIDATE.to_string(),
            25,
        ))));
        memory.save_shadow(shadow.lock().await.as_ref()).unwrap();
        let control = PlaybookControl {
            memory: memory.clone(),
            export_dir,
            shadow: Some(shadow.clone()),
        };
        let mut state = state(Some("secret"));
        state.playbooks = Some(control);

        let response = approve(
            State(state),
            bearer("secret"),
            Json(ApproveBody { version: 8 }),
        )
        .await
        .unwrap();

        assert_eq!(response.0["active"], serde_json::json!(8));
        assert!(
            shadow.lock().await.is_none(),
            "the running engine abandons the approved candidate's window"
        );
        assert!(memory.load_shadow().is_none());
        let journal = memory.recent_journal(10, None).unwrap();
        assert!(
            journal
                .iter()
                .any(|entry| entry.text.contains("shadow_abandoned")),
            "the abandonment is journalled: {journal:?}"
        );
    }

    #[tokio::test]
    async fn reject_writes_an_inactive_audit_row_and_clears_the_board() {
        let memory = seeded(8);
        memory.save_playbook_review(&review(8, "pending")).unwrap();
        let state = with_playbooks(memory.clone(), Some("secret"));
        let view = crate::snapshot::PlaybookReviewView::from(
            &memory.pending_playbook_review().unwrap().unwrap(),
        );
        state.snapshot.write().await.pending_playbook = Some(view);
        let mut events = state.bus.subscribe();

        let response = reject(
            State(state.clone()),
            bearer("secret"),
            Json(RejectBody {
                version: 8,
                reason: Some("the edit cuts a guard".into()),
            }),
        )
        .await
        .unwrap();
        assert_eq!(response.0["rejected"], serde_json::json!(8));

        let audit = memory.playbook_audit().unwrap();
        assert_eq!(audit.len(), 1);
        assert!(!audit[0].active);
        assert_eq!(audit[0].actor, "owner");
        assert_eq!(audit[0].reason, "the edit cuts a guard");
        assert_eq!(
            memory.playbook_review(8).unwrap().unwrap().status,
            "rejected"
        );
        assert!(state.snapshot.read().await.pending_playbook.is_none());

        let mut change = false;
        let mut snapshot = false;
        while let Ok(event) = events.try_recv() {
            change |= event.kind == "playbook_change";
            snapshot |= event.kind == "snapshot";
        }
        assert!(change && snapshot);
    }

    #[tokio::test]
    async fn a_missing_review_still_lets_the_owner_decide() {
        let memory = seeded(8);
        let state = with_playbooks(memory.clone(), Some("secret"));
        let response = approve(
            State(state),
            bearer("secret"),
            Json(ApproveBody { version: 8 }),
        )
        .await
        .unwrap();
        assert_eq!(response.0["active"], serde_json::json!(8));
        assert_eq!(memory.current_playbook().unwrap().version, 8);
    }
}
