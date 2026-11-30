//! REST API under `/api`, plus `/health` and `/ready`.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ergo_core::{
    Graph, MASK, NodeKind, Redaction, Registry, RunRequest, blocks_test_run, has_errors, validate,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::{error, warn};

use crate::db::Db;
use crate::ha::Ha;
use crate::mqtt::Mqtt;
use crate::triggers::Triggers;
use ergo_core::Engine;
use ergo_nodes::{PUSH_TITLE, PushSubscription, URGENCIES, WebPush};

pub struct AppState {
    pub db: Arc<Db>,
    pub engine: Arc<Engine>,
    pub ha: Arc<Ha>,
    /// None when MQTT is turned off.
    pub mqtt: Option<Arc<Mqtt>>,
    /// Why MQTT is off although `mqtt_url` asks for it (bad setting, or the
    /// broker couldn't be reached at startup).
    pub mqtt_error: Option<String>,
    pub triggers: Arc<Triggers>,
    pub push: Arc<WebPush>,
    pub started: Instant,
    /// Run history limits: (days, max runs).
    pub retention: (u32, u32),
}

type AppStateRef = State<Arc<AppState>>;

pub struct ApiError(StatusCode, Value);

impl ApiError {
    fn not_found() -> Self {
        Self(StatusCode::NOT_FOUND, json!({ "error": "not found" }))
    }
    fn bad(status: StatusCode, message: impl Into<String>) -> Self {
        Self(status, json!({ "error": message.into() }))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        error!(error = %e, "request failed");
        Self::bad(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}

type ApiResult = Result<Json<Value>, ApiError>;

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/ready", get(ready))
        .route("/api/workflows", get(list_workflows).post(create_workflow))
        .route(
            "/api/workflows/{id}",
            get(get_workflow).put(save_workflow).delete(delete_workflow),
        )
        .route("/api/workflows/{id}/activate", post(activate))
        .route("/api/workflows/{id}/enable", post(enable))
        .route("/api/workflows/{id}/disable", post(disable))
        .route("/api/workflows/{id}/run", post(run_workflow))
        .route("/api/workflows/{id}/duplicate", post(duplicate_workflow))
        .route("/api/export", get(export_workflows))
        .route("/api/import", post(import_workflows))
        .route("/api/runs", get(list_runs))
        .route("/api/runs/{id}", get(get_run))
        .route("/api/nodes", get(nodes))
        .route("/api/entities", get(entities))
        .route("/api/ha/actions", get(ha_actions))
        .route("/api/cron/preview", post(cron_preview))
        .route("/api/db/tables", get(db_tables))
        .route("/api/db/tables/{name}", get(db_rows))
        .route("/api/mqtt/messages", get(mqtt_messages).delete(mqtt_clear))
        .route("/api/mqtt/watch", post(mqtt_watch))
        .route("/api/mqtt/publish", post(mqtt_publish))
        .route("/api/push", get(push_info))
        .route("/api/push/subscriptions", post(push_subscribe))
        .route(
            "/api/push/subscriptions/{id}",
            axum::routing::delete(push_unsubscribe),
        )
        .route("/api/push/subscriptions/{id}/test", post(push_test))
        .layer(axum::middleware::from_fn(same_origin_only))
        .with_state(state)
}

/// Refuses requests that change things when the browser says they came from
/// another site. Routes with no body (run, activate, enable, disable,
/// duplicate, push test) need no CORS preflight, so without this a page on
/// another site that knew the Ingress address could fire them with the
/// user's HA session. HA's Ingress URL and cookie are the first lock; this is
/// the second.
///
/// Only `Sec-Fetch-Site` is checked: every current browser sends it, the UI
/// sends `same-origin`, and tools such as curl or the healthcheck send none.
/// `Origin` is not compared with `Host`, because HA's Ingress proxy rewrites
/// the host.
async fn same_origin_only(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    use axum::http::Method;
    let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    let site = req.headers().get("sec-fetch-site").map(|v| v.as_bytes());
    if !safe && site.is_some_and(|s| s != b"same-origin" && s != b"none") {
        warn!(method = %req.method(), path = %req.uri().path(), "refused a cross-site request");
        return ApiError::bad(StatusCode::FORBIDDEN, "cross-site requests are not allowed")
            .into_response();
    }
    next.run(req).await
}

/// Liveness for the add-on watchdog. Deliberately ignores HA and MQTT, so an
/// HA restart doesn't get ergo restarted too.
async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

async fn ready(State(s): AppStateRef) -> Response {
    let ha = s.ha.status();
    let mqtt = s.mqtt.as_ref().map(|m| m.status());
    let db = s.db.ping();
    // MQTT is optional: only a configured-but-down broker degrades readiness.
    let mqtt_ok = s.mqtt_error.is_none() && mqtt.as_ref().is_none_or(|m| m.connected);
    let ok = ha.connected && db.is_ok() && mqtt_ok;
    let body = json!({
        "status": if ok { "ok" } else { "degraded" },
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_s": s.started.elapsed().as_secs(),
        "checks": {
            "ha_websocket": {
                "ok": ha.connected,
                "error": ha.error,
                "last_event_at": ha.last_event_at,
                "ha_version": ha.version,
            },
            "mqtt": {
                "ok": mqtt_ok,
                "enabled": mqtt.is_some(),
                "configured": mqtt.as_ref().is_some_and(|m| m.configured),
                "connected": mqtt.as_ref().is_some_and(|m| m.connected),
                "broker": mqtt.as_ref().and_then(|m| m.broker.clone()),
                "error": s.mqtt_error.clone().or_else(|| mqtt.as_ref().and_then(|m| m.error.clone())),
            },
            "database": { "ok": db.is_ok(), "error": db.err().map(|e| e.to_string()) },
            "scheduler": { "ok": true, "time_zone": s.triggers.time_zone().name() },
        }
    });
    let code = if ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(body)).into_response()
}

fn workflow_json(s: &AppState, id: &str) -> ApiResult {
    let wf = s.db.get_workflow(id)?.ok_or_else(ApiError::not_found)?;
    let issues = validate(&wf.draft, s.engine.registry());
    Ok(Json(json!({ "workflow": wf, "issues": issues })))
}

async fn list_workflows(State(s): AppStateRef) -> ApiResult {
    Ok(Json(json!(s.db.list_workflows()?)))
}

#[derive(Deserialize)]
struct CreateBody {
    name: String,
    #[serde(default)]
    draft: Option<Graph>,
}

async fn create_workflow(State(s): AppStateRef, Json(body): Json<CreateBody>) -> ApiResult {
    let name = body.name.trim();
    if name.is_empty() {
        return Err(ApiError::bad(
            StatusCode::UNPROCESSABLE_ENTITY,
            "name is required",
        ));
    }
    let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    s.db.create_workflow(&id, name, &body.draft.unwrap_or_default())?;
    workflow_json(&s, &id)
}

async fn get_workflow(State(s): AppStateRef, Path(id): Path<String>) -> ApiResult {
    workflow_json(&s, &id)
}

#[derive(Deserialize)]
struct SaveBody {
    name: Option<String>,
    draft: Option<Graph>,
}

async fn save_workflow(
    State(s): AppStateRef,
    Path(id): Path<String>,
    Json(body): Json<SaveBody>,
) -> ApiResult {
    let name = body
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty());
    if !s.db.save_draft(&id, name, body.draft.as_ref())? {
        return Err(ApiError::not_found());
    }
    workflow_json(&s, &id)
}

async fn delete_workflow(State(s): AppStateRef, Path(id): Path<String>) -> ApiResult {
    let wf = s.db.get_workflow(&id)?.ok_or_else(ApiError::not_found)?;
    // A workflow that is live and on must be stopped first, so nothing is
    // deleted while its triggers can still fire.
    if wf.enabled && wf.active_version.is_some() {
        return Err(ApiError::bad(
            StatusCode::CONFLICT,
            "Turn this workflow off before deleting it.",
        ));
    }
    if !s.db.delete_workflow(&id)? {
        return Err(ApiError::not_found());
    }
    s.triggers.reload()?;
    Ok(Json(json!({ "deleted": id })))
}

async fn duplicate_workflow(State(s): AppStateRef, Path(id): Path<String>) -> ApiResult {
    let copy =
        s.db.duplicate_workflow(&id)?
            .ok_or_else(ApiError::not_found)?;
    workflow_json(&s, &copy)
}

async fn activate(State(s): AppStateRef, Path(id): Path<String>) -> ApiResult {
    let wf = s.db.get_workflow(&id)?.ok_or_else(ApiError::not_found)?;
    let issues = validate(&wf.draft, s.engine.registry());
    if has_errors(&issues) {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": "fix the errors before activating", "issues": issues }),
        ));
    }
    s.db.activate(&id, &wf.draft)?;
    s.triggers.reload()?;
    workflow_json(&s, &id)
}

async fn set_enabled(s: &AppState, id: &str, enabled: bool) -> ApiResult {
    if !s.db.set_enabled(id, enabled)? {
        return Err(ApiError::not_found());
    }
    s.triggers.reload()?;
    workflow_json(s, id)
}

async fn enable(State(s): AppStateRef, Path(id): Path<String>) -> ApiResult {
    set_enabled(&s, &id, true).await
}

async fn disable(State(s): AppStateRef, Path(id): Path<String>) -> ApiResult {
    set_enabled(&s, &id, false).await
}

#[derive(Deserialize, Default)]
struct RunBody {
    /// Trigger node to start from; default: the first manual trigger, else the first trigger.
    node: Option<String>,
    /// Run the draft (a test run) instead of the active version.
    #[serde(default)]
    draft: bool,
}

async fn run_workflow(
    State(s): AppStateRef,
    Path(id): Path<String>,
    body: Option<Json<RunBody>>,
) -> ApiResult {
    let body = body.map(|b| b.0).unwrap_or_default();
    let wf = s.db.get_workflow(&id)?.ok_or_else(ApiError::not_found)?;
    let (version, graph) = if body.draft {
        // Unfinished steps don't stop a test run; they fail if it reaches them.
        let issues = validate(&wf.draft, s.engine.registry());
        if blocks_test_run(&issues) {
            return Err(ApiError(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({ "error": "fix the errors before running", "issues": issues }),
            ));
        }
        (0, wf.draft)
    } else {
        s.db.active_graph(&id)?.ok_or_else(|| {
            ApiError::bad(
                StatusCode::CONFLICT,
                "this workflow has no active version yet",
            )
        })?
    };

    let registry = s.engine.registry();
    let is_trigger = |kind: &str| registry.kind_of(kind) == Some(NodeKind::Trigger);
    let node = match &body.node {
        Some(n) => graph.node(n),
        None => graph
            .nodes
            .iter()
            .find(|n| n.kind == "trigger.manual")
            .or_else(|| graph.nodes.iter().find(|n| is_trigger(&n.kind))),
    }
    .filter(|n| is_trigger(&n.kind))
    .cloned()
    .ok_or_else(|| ApiError::bad(StatusCode::UNPROCESSABLE_ENTITY, "no trigger to start from"))?;

    // A run started by hand simulates its trigger with current data. Every
    // trigger carries `time`, so templates can always use {{ trigger.time }}.
    let now = chrono::Utc::now().with_timezone(&s.triggers.time_zone());
    let time = now.format("%Y-%m-%d %H:%M").to_string();
    let trigger = match node.kind.as_str() {
        "trigger.state" => {
            let entity_id = node.config["entity_id"].as_str().unwrap_or_default();
            let current = s.ha.state(entity_id);
            json!({
                "kind": "state", "time": time, "node": node.id, "id": node.label, "simulated": true,
                "entity_id": entity_id,
                "from": null,
                "to": current.as_ref().and_then(|c| c["state"].as_str()),
                "from_state": null,
                "to_state": current,
            })
        }
        "trigger.mqtt" => {
            // Replays the newest message seen on the topic, if there is one.
            let filter = node.config["topic"].as_str().unwrap_or_default().trim();
            let latest = s.mqtt.as_ref().and_then(|m| m.latest_received(filter));
            let mut event = match &latest {
                Some(m) if !m.binary => {
                    crate::triggers::mqtt_event(&m.topic, m.payload.as_bytes(), m.qos)
                }
                // No message yet: a wildcard-free filter is the topic itself.
                _ => crate::triggers::mqtt_event(
                    if filter.contains(['+', '#']) {
                        ""
                    } else {
                        filter
                    },
                    b"",
                    0,
                ),
            };
            event["time"] = json!(time);
            event["node"] = json!(node.id);
            event["id"] = json!(node.label);
            event["simulated"] = json!(true);
            event
        }
        "trigger.cron" => {
            json!({
                "kind": "cron", "time": time, "node": node.id, "id": node.label, "simulated": true,
                "scheduled": now.format("%Y-%m-%d %H:%M").to_string(),
                "scheduled_iso": now.to_rfc3339(),
            })
        }
        _ => json!({ "kind": "manual", "time": time, "node": node.id, "id": node.label }),
    };

    let outcome = s.engine.start(RunRequest {
        workflow_id: id,
        version,
        graph: Arc::new(graph),
        trigger_node: node.id,
        trigger,
    });
    Ok(Json(json!(outcome)))
}

/// The export file: workflows' names and drafts, to import into another ergo.
#[derive(Serialize, Deserialize)]
pub struct ExportFile {
    pub format: String,
    pub version: u32,
    #[serde(default)]
    pub exported_at: String,
    #[serde(default)]
    pub ergo_version: String,
    pub workflows: Vec<ExportedWorkflow>,
}

#[derive(Serialize, Deserialize)]
pub struct ExportedWorkflow {
    pub name: String,
    pub draft: Graph,
    /// Steps whose passwords or tokens were left out of the file; import
    /// reports them so they get filled in again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets_removed: Vec<String>,
}

/// A workflow as it goes into an export file. Unless `include_secrets`, its
/// steps' literal passwords, tokens and API keys are emptied (template
/// references stay) and the steps that had some are listed.
pub fn exported(
    registry: &Registry,
    name: String,
    mut draft: Graph,
    include_secrets: bool,
) -> ExportedWorkflow {
    let secrets_removed = if include_secrets {
        Vec::new()
    } else {
        registry.redact_graph(&mut draft, Redaction::Blank)
    };
    ExportedWorkflow {
        name,
        draft,
        secrets_removed,
    }
}

const EXPORT_FORMAT: &str = "ergo.workflows";
const EXPORT_VERSION: u32 = 1;

impl ExportFile {
    pub fn new(workflows: Vec<ExportedWorkflow>) -> Self {
        Self {
            format: EXPORT_FORMAT.into(),
            version: EXPORT_VERSION,
            exported_at: chrono::Utc::now().to_rfc3339(),
            ergo_version: env!("CARGO_PKG_VERSION").into(),
            workflows,
        }
    }
}

#[derive(Deserialize)]
struct ExportQuery {
    /// Comma-separated workflow ids; all workflows when absent.
    ids: Option<String>,
    /// Keep passwords, tokens and API keys in the file (off by default).
    #[serde(default)]
    include_secrets: bool,
}

async fn export_workflows(State(s): AppStateRef, Query(q): Query<ExportQuery>) -> ApiResult {
    let ids: Option<Vec<&str>> = q.ids.as_deref().map(|ids| ids.split(',').collect());
    let workflows =
        s.db.list_workflows()?
            .into_iter()
            .filter(|wf| ids.as_ref().is_none_or(|ids| ids.contains(&wf.id.as_str())))
            .map(|wf| exported(s.engine.registry(), wf.name, wf.draft, q.include_secrets))
            .collect();
    Ok(Json(json!(ExportFile::new(workflows))))
}

/// Adds every workflow in an export file as a new draft; nothing goes live
/// until it is checked (entity ids may differ here) and activated.
async fn import_workflows(
    State(s): AppStateRef,
    body: Result<Json<ExportFile>, axum::extract::rejection::JsonRejection>,
) -> ApiResult {
    let Json(file) = body.map_err(|e| {
        warn!(error = %e.body_text(), "import rejected");
        ApiError::bad(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This isn't an ergo export file.",
        )
    })?;
    if file.format != EXPORT_FORMAT {
        return Err(ApiError::bad(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This isn't an ergo export file.",
        ));
    }
    if file.version > EXPORT_VERSION {
        return Err(ApiError::bad(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "This file is from a newer ergo ({}); update this one first.",
                file.ergo_version
            ),
        ));
    }
    let missing_secrets: Vec<usize> = file
        .workflows
        .iter()
        .map(|wf| wf.secrets_removed.len())
        .collect();
    let workflows: Vec<(String, Graph)> = file
        .workflows
        .into_iter()
        .map(|wf| (wf.name.trim().to_string(), wf.draft))
        .collect();
    if workflows.iter().any(|(name, _)| name.is_empty()) {
        return Err(ApiError::bad(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Every workflow in the file needs a name.",
        ));
    }
    let created = s.db.import_workflows(&workflows)?;
    let created: Vec<Value> = created
        .into_iter()
        .zip(missing_secrets)
        .map(|((id, name), missing)| json!({ "id": id, "name": name, "missing_secrets": missing }))
        .collect();
    Ok(Json(json!({ "created": created })))
}

#[derive(Deserialize)]
struct RunsQuery {
    workflow: Option<String>,
    limit: Option<u32>,
}

async fn list_runs(State(s): AppStateRef, Query(q): Query<RunsQuery>) -> ApiResult {
    let limit = q.limit.unwrap_or(50).min(500);
    Ok(Json(json!(s.db.list_runs(q.workflow.as_deref(), limit)?)))
}

async fn get_run(State(s): AppStateRef, Path(id): Path<String>) -> ApiResult {
    let (run, mut nodes) = s.db.get_run(&id)?.ok_or_else(ApiError::not_found)?;
    // Records from before secrets were masked at the source.
    for node in &mut nodes {
        s.engine
            .registry()
            .redact_config(&node.node_type, &mut node.config, Redaction::Mask);
    }
    Ok(Json(json!({ "run": run, "nodes": nodes })))
}

async fn nodes(State(s): AppStateRef) -> ApiResult {
    Ok(Json(json!(s.engine.registry().schemas())))
}

async fn entities(State(s): AppStateRef) -> ApiResult {
    Ok(Json(json!(s.ha.entities())))
}

/// HA's action catalog, for the action picker.
async fn ha_actions(State(s): AppStateRef) -> ApiResult {
    s.ha.services()
        .await
        .map(Json)
        .map_err(|e| ApiError::bad(StatusCode::SERVICE_UNAVAILABLE, e))
}

#[derive(Deserialize)]
struct CronBody {
    cron: String,
}

async fn cron_preview(State(s): AppStateRef, Json(body): Json<CronBody>) -> ApiResult {
    match s.triggers.preview(&body.cron, 5) {
        Ok(next) => Ok(Json(
            json!({ "next": next, "time_zone": s.triggers.time_zone().name() }),
        )),
        Err(e) => Err(ApiError::bad(StatusCode::UNPROCESSABLE_ENTITY, e)),
    }
}

// Read-only database viewer.

async fn db_tables(State(s): AppStateRef) -> ApiResult {
    Ok(Json(json!({
        "path": s.db.path().display().to_string(),
        "tables": s.db.browse_tables()?,
        "retention": { "days": s.retention.0, "max_runs": s.retention.1 },
    })))
}

#[derive(Deserialize)]
struct RowsQuery {
    offset: Option<i64>,
    limit: Option<i64>,
}

async fn db_rows(
    State(s): AppStateRef,
    Path(name): Path<String>,
    Query(q): Query<RowsQuery>,
) -> ApiResult {
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    let mut page =
        s.db.browse_rows(&name, offset, limit)?
            .ok_or_else(ApiError::not_found)?;
    mask_rows(
        s.engine.registry(),
        &page.table,
        &page.columns,
        &mut page.rows,
    );
    Ok(Json(json!(page)))
}

/// Masks secrets on the Database page: steps' passwords and tokens inside
/// workflow graphs and recorded step settings, and browsers' push keys.
fn mask_rows(registry: &Registry, table: &str, columns: &[String], rows: &mut [Vec<Value>]) {
    let col = |name: &str| columns.iter().position(|c| c == name);
    // A JSON column held as text: parsed, masked, written back if it changed.
    fn json_text(cell: &mut Value, mask: impl FnOnce(&mut Value) -> bool) {
        if let Some(mut v) = cell
            .as_str()
            .and_then(|t| serde_json::from_str::<Value>(t).ok())
            && mask(&mut v)
        {
            *cell = Value::String(v.to_string());
        }
    }
    let graph = |cell: &mut Value| {
        json_text(cell, |v| {
            let Ok(mut g) = serde_json::from_value::<Graph>(v.clone()) else {
                return false;
            };
            if registry.redact_graph(&mut g, Redaction::Mask).is_empty() {
                return false;
            }
            *v = json!(g);
            true
        })
    };
    match table {
        "workflows" => {
            if let Some(i) = col("draft") {
                rows.iter_mut().for_each(|r| graph(&mut r[i]));
            }
        }
        "workflow_versions" => {
            if let Some(i) = col("graph") {
                rows.iter_mut().for_each(|r| graph(&mut r[i]));
            }
        }
        "run_nodes" => {
            if let (Some(c), Some(t)) = (col("config"), col("node_type")) {
                for r in rows.iter_mut() {
                    let kind = r[t].as_str().unwrap_or_default().to_string();
                    json_text(&mut r[c], |v| {
                        registry.redact_config(&kind, v, Redaction::Mask)
                    });
                }
            }
        }
        "push_subscriptions" => {
            for name in ["p256dh", "auth"] {
                if let Some(i) = col(name) {
                    rows.iter_mut().for_each(|r| r[i] = Value::from(MASK));
                }
            }
        }
        _ => {}
    }
}

// MQTT monitor: what ergo published, and what arrives on a watched filter.
// With MQTT turned off, these answer 404.

fn mqtt(s: &AppState) -> Result<&Arc<Mqtt>, ApiError> {
    s.mqtt.as_ref().ok_or_else(ApiError::not_found)
}

#[derive(Deserialize)]
struct MessagesQuery {
    after: Option<u64>,
}

async fn mqtt_messages(State(s): AppStateRef, Query(q): Query<MessagesQuery>) -> ApiResult {
    Ok(Json(json!(mqtt(&s)?.messages(q.after.unwrap_or(0)))))
}

async fn mqtt_clear(State(s): AppStateRef) -> ApiResult {
    mqtt(&s)?.clear();
    Ok(Json(json!({ "cleared": true })))
}

#[derive(Deserialize)]
struct PublishBody {
    topic: String,
    #[serde(default)]
    payload: String,
    #[serde(default)]
    qos: u8,
    #[serde(default)]
    retain: bool,
}

/// Sends a message by hand, from the MQTT page.
async fn mqtt_publish(State(s): AppStateRef, Json(body): Json<PublishBody>) -> ApiResult {
    use ergo_nodes::MqttPublisher;
    let topic = body.topic.trim();
    if topic.is_empty() || topic.contains(['+', '#']) {
        return Err(ApiError::bad(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Publish to one topic, without + or #.",
        ));
    }
    mqtt(&s)?
        .publish(
            topic,
            body.payload.into_bytes(),
            body.qos.min(2),
            body.retain,
        )
        .await
        .map_err(|e| ApiError::bad(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "published": topic })))
}

#[derive(Deserialize)]
struct WatchBody {
    /// A topic filter such as `home/#`; null stops watching.
    filter: Option<String>,
}

async fn mqtt_watch(State(s): AppStateRef, Json(body): Json<WatchBody>) -> ApiResult {
    let filter = body
        .filter
        .map(|f| f.trim().to_string())
        .filter(|f| !f.is_empty());
    mqtt(&s)?
        .watch(filter.clone())
        .await
        .map_err(|e| ApiError::bad(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    Ok(Json(json!({ "filter": filter })))
}

/// The key browsers subscribe with, and the browsers that did.
async fn push_info(State(s): AppStateRef) -> ApiResult {
    let subs = s.db.push_subscriptions()?;
    Ok(Json(json!({
        "public_key": s.push.public_key(),
        "urgencies": URGENCIES,
        "subscriptions": subs
            .iter()
            .map(|sub| json!({ "id": sub.id, "name": sub.name, "endpoint": sub.endpoint }))
            .collect::<Vec<_>>(),
    })))
}

/// What `PushSubscription.toJSON()` gives in the browser, plus a name.
#[derive(Deserialize)]
struct SubscribeBody {
    name: String,
    subscription: BrowserSubscription,
}

#[derive(Deserialize)]
struct BrowserSubscription {
    endpoint: String,
    keys: BrowserKeys,
}

#[derive(Deserialize)]
struct BrowserKeys {
    p256dh: String,
    auth: String,
}

async fn push_subscribe(State(s): AppStateRef, Json(body): Json<SubscribeBody>) -> ApiResult {
    let endpoint = body.subscription.endpoint.trim();
    if !endpoint.starts_with("https://") {
        return Err(ApiError::bad(
            StatusCode::UNPROCESSABLE_ENTITY,
            "a push endpoint must be an https address",
        ));
    }
    let name = match body.name.trim() {
        "" => "A browser".to_string(),
        n => n.chars().take(60).collect(),
    };
    let id = s.db.save_push_subscription(&PushSubscription {
        id: uuid::Uuid::new_v4().simple().to_string()[..12].to_string(),
        name,
        endpoint: endpoint.to_string(),
        p256dh: body.subscription.keys.p256dh,
        auth: body.subscription.keys.auth,
    })?;
    Ok(Json(json!({ "id": id })))
}

async fn push_unsubscribe(State(s): AppStateRef, Path(id): Path<String>) -> ApiResult {
    if !s.db.delete_push_subscription(&id)? {
        return Err(ApiError::bad(StatusCode::NOT_FOUND, "no such browser"));
    }
    Ok(Json(json!({ "deleted": id })))
}

/// Sends a test notification to one browser.
async fn push_test(State(s): AppStateRef, Path(id): Path<String>) -> ApiResult {
    let payload = json!({
        "title": PUSH_TITLE,
        "body": "Notifications work on this browser.",
        "url": "",
        "tag": "ergo-test",
    });
    let report = s
        .push
        .send(Some(&id), &payload, "normal")
        .await
        .map_err(|e| ApiError::bad(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    if let Some((_, e)) = report.failed.first() {
        return Err(ApiError::bad(StatusCode::BAD_GATEWAY, e.clone()));
    }
    if !report.removed.is_empty() {
        return Err(ApiError::bad(
            StatusCode::GONE,
            "this browser had turned notifications off; turn them on again",
        ));
    }
    Ok(Json(json!({ "sent": report.sent })))
}

#[cfg(test)]
mod secret_tests {
    use super::*;

    fn graph() -> Graph {
        serde_json::from_value(json!({
            "nodes": [
                { "id": "t", "type": "trigger.manual" },
                { "id": "dl", "type": "http.download", "config": {
                    "url": "https://x.io/feed?token=abc",
                    "auth": { "type": "bearer", "token": "t-456" } } }
            ]
        }))
        .unwrap()
    }

    #[test]
    fn exports_leave_secrets_out_unless_asked() {
        let reg = crate::offline_registry().unwrap();
        let wf = exported(&reg, "Feed".into(), graph(), false);
        assert_eq!(wf.secrets_removed, vec!["dl".to_string()]);
        let text = serde_json::to_string(&wf).unwrap();
        assert!(!text.contains("t-456") && !text.contains("abc"), "{text}");
        // The list travels in the file, so import can report it.
        let back: ExportedWorkflow = serde_json::from_str(&text).unwrap();
        assert_eq!(back.secrets_removed, vec!["dl".to_string()]);

        let full = exported(&reg, "Feed".into(), graph(), true);
        assert!(full.secrets_removed.is_empty());
        let text = serde_json::to_string(&full).unwrap();
        assert!(text.contains("t-456") && !text.contains("secrets_removed"));
    }

    #[test]
    fn the_database_page_masks_secrets() {
        let reg = crate::offline_registry().unwrap();
        let cols = |c: &[&str]| c.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        let mut rows = vec![vec![json!("w1"), json!(json!(graph()).to_string())]];
        mask_rows(&reg, "workflows", &cols(&["id", "draft"]), &mut rows);
        let draft = rows[0][1].as_str().unwrap();
        assert!(!draft.contains("t-456") && draft.contains(MASK), "{draft}");

        let config =
            json!({ "url": "https://x.io", "auth": { "type": "basic", "password": "pw" } });
        let mut rows = vec![vec![json!("http.download"), json!(config.to_string())]];
        mask_rows(
            &reg,
            "run_nodes",
            &cols(&["node_type", "config"]),
            &mut rows,
        );
        assert!(!rows[0][1].as_str().unwrap().contains("\"pw\""));

        let mut rows = vec![vec![json!("b1"), json!("BNc…"), json!("k3y")]];
        mask_rows(
            &reg,
            "push_subscriptions",
            &cols(&["id", "p256dh", "auth"]),
            &mut rows,
        );
        assert_eq!(rows[0], vec![json!("b1"), json!(MASK), json!(MASK)]);

        // Other tables and cells without secrets are left exactly as they were.
        let mut rows = vec![vec![json!("{\"a\":1}")]];
        mask_rows(&reg, "meta", &cols(&["value"]), &mut rows);
        assert_eq!(rows[0][0], "{\"a\":1}");
    }
}

#[cfg(test)]
mod same_origin_tests {
    use super::same_origin_only;
    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::routing::post;
    use tower::ServiceExt;

    fn app() -> Router {
        Router::new()
            .route(
                "/api/workflows/{id}/run",
                post(|| async { "ran" }).get(|| async { "read" }),
            )
            .layer(axum::middleware::from_fn(same_origin_only))
    }

    async fn status(method: &str, site: Option<&str>) -> StatusCode {
        let mut req = Request::builder()
            .method(method)
            .uri("/api/workflows/x/run");
        if let Some(site) = site {
            req = req.header("sec-fetch-site", site);
        }
        app()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn refuses_changes_from_other_sites() {
        for site in ["cross-site", "same-site", "something-new"] {
            assert_eq!(
                status("POST", Some(site)).await,
                StatusCode::FORBIDDEN,
                "{site}"
            );
        }
    }

    #[tokio::test]
    async fn lets_the_ui_tools_and_reads_through() {
        assert_eq!(status("POST", Some("same-origin")).await, StatusCode::OK);
        assert_eq!(status("POST", Some("none")).await, StatusCode::OK);
        assert_eq!(status("POST", None).await, StatusCode::OK);
        assert_eq!(status("GET", Some("cross-site")).await, StatusCode::OK);
    }
}
