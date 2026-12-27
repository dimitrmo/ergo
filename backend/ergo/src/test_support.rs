//! Stand-ins for the systems ergo talks to, for the tests in this crate: a
//! Home Assistant WebSocket server, an MQTT broker, and an ergo built on them.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use bytes::BytesMut;
use ergo_core::{Engine, Graph, TempSpace};
use ergo_nodes::{MqttPublisher, WebPush};
use futures_util::{SinkExt, StreamExt};
use rumqttc::{
    ConnAck, ConnectReturnCode, Packet, PubAck, PubComp, PubRec, PubRel, Publish, QoS, SubAck,
    SubscribeReasonCode, UnsubAck,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

use crate::api::{self, AppState};
use crate::db::Db;
use crate::ha::Ha;
use crate::mqtt::{Broker, Mqtt};
use crate::triggers::Triggers;

/// Waits until `f` gives something, for at most 10 s.
pub async fn eventually<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Long enough for something that should not happen to have happened.
pub async fn settle() {
    tokio::time::sleep(Duration::from_millis(150)).await;
}

pub fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ergo-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn graph(v: Value) -> Graph {
    serde_json::from_value(v).unwrap()
}

/// How the fake Home Assistant behaves; the default is a healthy one.
#[derive(Clone, Default)]
pub struct HaScript {
    pub greeting: Option<Value>,
    pub reject_auth: bool,
    pub refuse_subscribe: bool,
    /// Hangs after the handshake: the connection stays open, and silent.
    pub ignore_pings: bool,
}

#[derive(Clone, Debug)]
enum ToErgo {
    Frame(String),
    HangUp,
}

/// A Home Assistant with one light and one select. It answers `light.fail`
/// with an error, never answers `light.silent`, and before it answers
/// `light.toggle` it reports the light's new state, as HA does.
pub struct FakeHa {
    pub url: String,
    pub connections: Arc<AtomicUsize>,
    /// Every command received after the handshake.
    pub commands: Arc<Mutex<Vec<Value>>>,
    to_ergo: broadcast::Sender<ToErgo>,
}

pub fn light(state: &str, context: &str) -> Value {
    json!({
        "entity_id": "light.hall", "state": state,
        "attributes": { "friendly_name": "Hall" }, "context": { "id": context },
    })
}

fn state_event(entity: &str, old: Value, new: Value) -> String {
    json!({ "id": 3, "type": "event", "event": { "data": {
        "entity_id": entity, "old_state": old, "new_state": new } } })
    .to_string()
}

impl FakeHa {
    pub async fn start(script: HaScript) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (to_ergo, _) = broadcast::channel(64);
        let ha = Self {
            url,
            connections: Arc::default(),
            commands: Arc::default(),
            to_ergo: to_ergo.clone(),
        };
        let (connections, commands) = (ha.connections.clone(), ha.commands.clone());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                connections.fetch_add(1, Ordering::SeqCst);
                let (script, commands, rx) =
                    (script.clone(), commands.clone(), to_ergo.subscribe());
                tokio::spawn(Self::session(stream, script, commands, rx));
            }
        });
        ha
    }

    async fn session(
        stream: tokio::net::TcpStream,
        script: HaScript,
        commands: Arc<Mutex<Vec<Value>>>,
        mut to_ergo: broadcast::Receiver<ToErgo>,
    ) {
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let text = |v: Value| Message::Text(v.to_string().into());
        let hello = script
            .greeting
            .unwrap_or(json!({ "type": "auth_required" }));
        let _ = ws.send(text(hello)).await;
        let Some(Ok(_)) = ws.next().await else { return };
        let _ = ws
            .send(text(if script.reject_auth {
                json!({ "type": "auth_invalid", "message": "Invalid access token" })
            } else {
                json!({ "type": "auth_ok", "ha_version": "2026.12.0" })
            }))
            .await;
        loop {
            let msg: Value = tokio::select! {
                out = to_ergo.recv() => match out {
                    Ok(ToErgo::Frame(t)) => {
                        let _ = ws.send(Message::Text(t.into())).await;
                        continue;
                    }
                    _ => return,
                },
                msg = ws.next() => match msg {
                    Some(Ok(Message::Text(t))) => serde_json::from_str(&t).unwrap(),
                    Some(Ok(_)) => continue,
                    _ => return,
                },
            };
            commands.lock().unwrap().push(msg.clone());
            let ok = |result: Value| json!({ "id": msg["id"], "type": "result", "success": true, "result": result });
            let failed = |m: &str| {
                json!({ "id": msg["id"], "type": "result", "success": false,
                        "error": { "code": "x", "message": m } })
            };
            let context = format!("ctx-{}", msg["id"]);
            let reply = match (msg["type"].as_str().unwrap(), msg["service"].as_str()) {
                ("get_config", _) => ok(json!({ "time_zone": "Europe/Athens" })),
                ("get_states", _) => ok(json!([
                    light("off", "boot"),
                    { "entity_id": "select.mode", "state": "eco",
                      "attributes": { "options": ["eco", "boost"], "unit_of_measurement": "mode" } },
                    { "state": "an entity without an id" },
                ])),
                ("ping", _) if script.ignore_pings => continue,
                ("ping", _) => json!({ "id": msg["id"], "type": "pong" }),
                ("subscribe_events", _) if script.refuse_subscribe => failed("no"),
                ("get_services", _) => ok(json!({ "light": { "toggle": {} } })),
                ("call_service", Some("fail")) => failed("the bulb is gone"),
                ("call_service", Some("silent")) => continue,
                ("call_service", Some("toggle")) => {
                    let event = state_event("light.hall", light("off", "x"), light("on", &context));
                    let _ = ws.send(Message::Text(event.into())).await;
                    ok(json!({ "context": { "id": context }, "response": null }))
                }
                _ => ok(json!({ "context": { "id": context } })),
            };
            let _ = ws.send(text(reply)).await;
        }
    }

    /// Sends a raw frame to ergo.
    pub fn send(&self, frame: impl Into<String>) {
        self.to_ergo.send(ToErgo::Frame(frame.into())).unwrap();
    }

    pub fn change_state(&self, entity: &str, old: Value, new: Value) {
        self.send(state_event(entity, old, new));
    }

    pub fn hang_up(&self) {
        self.to_ergo.send(ToErgo::HangUp).unwrap();
    }

    pub fn services_called(&self) -> Vec<String> {
        let commands = self.commands.lock().unwrap();
        commands
            .iter()
            .filter_map(|c| c["service"].as_str().map(str::to_string))
            .collect()
    }

    /// An ergo client, connected and with the entities loaded.
    pub async fn client(&self) -> Arc<Ha> {
        let ha = self.connecting_client();
        eventually("connected to HA", || {
            (ha.status().connected && ha.time_zone().is_some() && !ha.entities().is_empty())
                .then_some(())
        })
        .await;
        ha
    }

    pub fn connecting_client(&self) -> Arc<Ha> {
        let (ha, rx) = Ha::new(&self.url, Some("token".into()), chrono_tz::UTC).unwrap();
        tokio::spawn(ha.clone().run(rx));
        ha
    }
}

/// What the fake broker saw, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Seen {
    Connect(Option<(String, String)>),
    Subscribe(String),
    Unsubscribe(String),
    Publish(String, Vec<u8>, u8, bool),
}

/// An MQTT broker for one client at a time, which acknowledges everything.
pub struct FakeBroker {
    pub port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    to_ergo: broadcast::Sender<Option<Publish>>,
}

impl FakeBroker {
    pub async fn start(code: ConnectReturnCode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (to_ergo, _) = broadcast::channel::<Option<Publish>>(2048);
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let (log, tx) = (seen.clone(), to_ergo.clone());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (log, mut rx) = (log.clone(), tx.subscribe());
                tokio::spawn(async move {
                    let mut buf = BytesMut::new();
                    let mut pkid = 0;
                    loop {
                        let mut out = BytesMut::new();
                        while let Ok(packet) = Packet::read(&mut buf, 1024 * 1024) {
                            let see = |s| log.lock().unwrap().push(s);
                            let reply = match packet {
                                Packet::Connect(c) => {
                                    see(Seen::Connect(c.login.map(|l| (l.username, l.password))));
                                    Packet::ConnAck(ConnAck::new(code, false))
                                }
                                Packet::Subscribe(s) => {
                                    for f in &s.filters {
                                        see(Seen::Subscribe(f.path.clone()));
                                    }
                                    let codes = s.filters.iter();
                                    let codes = codes.map(|f| SubscribeReasonCode::Success(f.qos));
                                    Packet::SubAck(SubAck::new(s.pkid, codes.collect()))
                                }
                                Packet::Unsubscribe(u) => {
                                    for t in &u.topics {
                                        see(Seen::Unsubscribe(t.clone()));
                                    }
                                    Packet::UnsubAck(UnsubAck::new(u.pkid))
                                }
                                Packet::Publish(p) => {
                                    let qos = p.qos as u8;
                                    see(Seen::Publish(p.topic, p.payload.to_vec(), qos, p.retain));
                                    match qos {
                                        0 => continue,
                                        1 => Packet::PubAck(PubAck::new(p.pkid)),
                                        _ => Packet::PubRec(PubRec::new(p.pkid)),
                                    }
                                }
                                Packet::PubRel(p) => Packet::PubComp(PubComp::new(p.pkid)),
                                Packet::PubRec(p) => Packet::PubRel(PubRel::new(p.pkid)),
                                Packet::PingReq => Packet::PingResp,
                                _ => continue,
                            };
                            reply.write(&mut out, 1024 * 1024).unwrap();
                        }
                        if stream.write_all(&out).await.is_err() {
                            return;
                        }
                        tokio::select! {
                            n = stream.read_buf(&mut buf) => {
                                if !matches!(n, Ok(n) if n > 0) { return }
                            }
                            msg = rx.recv() => {
                                let Ok(Some(mut p)) = msg else { return };
                                pkid += 1;
                                p.pkid = if p.qos == QoS::AtMostOnce { 0 } else { pkid };
                                let mut out = BytesMut::new();
                                Packet::Publish(p).write(&mut out, 1024 * 1024).unwrap();
                                let _ = stream.write_all(&out).await;
                            }
                        }
                    }
                });
            }
        });
        Self {
            port,
            seen,
            to_ergo,
        }
    }

    pub async fn healthy() -> Self {
        Self::start(ConnectReturnCode::Success).await
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    pub async fn wait_for(&self, what: Seen) {
        eventually(&format!("{what:?}"), || {
            self.seen().contains(&what).then_some(())
        })
        .await;
    }

    /// Delivers a message to ergo.
    pub fn deliver(&self, topic: &str, payload: &[u8], qos: QoS, retain: bool) {
        let mut p = Publish::new(topic, qos, payload);
        p.retain = retain;
        self.to_ergo.send(Some(p)).unwrap();
    }

    pub fn hang_up(&self) {
        self.to_ergo.send(None).unwrap();
    }

    pub fn address(&self) -> Broker {
        Broker::parse(&format!("mqtt://127.0.0.1:{}", self.port)).unwrap()
    }

    pub async fn client(&self) -> Arc<Mqtt> {
        Mqtt::connect(self.address(), Duration::from_secs(5))
            .await
            .unwrap()
    }
}

/// An ergo with its own data folder, driven through its HTTP API.
pub struct App {
    pub state: Arc<AppState>,
    pub dir: PathBuf,
    router: Router,
}

impl App {
    /// Home Assistant never connects, and MQTT is off.
    pub async fn offline() -> Self {
        let (ha, _) = Ha::new("http://localhost:8123", None, chrono_tz::UTC).unwrap();
        Self::with(ha, None).await
    }

    pub async fn with(ha: Arc<Ha>, mqtt: Option<Arc<Mqtt>>) -> Self {
        let dir = temp_dir();
        let db = Arc::new(Db::open(&dir).unwrap());
        let push = Arc::new(WebPush::new(&WebPush::generate_key(), db.clone()).unwrap());
        let publisher = mqtt.clone().map(|m| m as Arc<dyn MqttPublisher>);
        let registry = Arc::new(ergo_nodes::registry(publisher, ha.clone(), push.clone()));
        let engine = Engine::new(registry, db.clone(), 20, Duration::from_secs(30))
            .with_temp_space(TempSpace::new(dir.join("tmp"), 1024 * 1024, 0));
        let triggers = Triggers::new(db.clone(), engine.clone(), ha.clone(), mqtt.clone());
        triggers.reload().unwrap();
        tokio::spawn(triggers.clone().dispatch_state_changes());
        tokio::spawn(triggers.clone().dispatch_mqtt_messages());
        let state = Arc::new(AppState {
            db,
            engine,
            ha,
            mqtt,
            mqtt_error: None,
            triggers,
            push,
            started: Instant::now(),
            retention: (7, 1000),
        });
        Self {
            router: api::router(state.clone()),
            state,
            dir,
        }
    }

    pub async fn raw(
        &self,
        method: &str,
        path: &str,
        content_type: Option<&str>,
        body: impl Into<Body>,
    ) -> (StatusCode, String) {
        let mut req = Request::builder().method(method).uri(path);
        if let Some(ct) = content_type {
            req = req.header("content-type", ct);
        }
        let res = self
            .router
            .clone()
            .oneshot(req.body(body.into()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    pub async fn send(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let json = Some("application/json");
        let (status, text) = self.raw(method, path, json, body.to_string()).await;
        (status, serde_json::from_str(&text).unwrap_or(json!(text)))
    }

    pub async fn get(&self, path: &str) -> (StatusCode, Value) {
        let (status, text) = self.raw("GET", path, None, Body::empty()).await;
        (status, serde_json::from_str(&text).unwrap_or(json!(text)))
    }

    /// A POST with no body, as the UI sends for activate, enable and so on.
    pub async fn post(&self, path: &str) -> (StatusCode, Value) {
        let (status, text) = self.raw("POST", path, None, Body::empty()).await;
        (status, serde_json::from_str(&text).unwrap_or(json!(text)))
    }

    /// Creates a workflow and returns its id.
    pub async fn create(&self, name: &str, draft: Value) -> String {
        let body = json!({ "name": name, "draft": draft });
        let (status, v) = self.send("POST", "/api/workflows", body).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        v["workflow"]["id"].as_str().unwrap().to_string()
    }

    /// Creates a workflow and turns it live.
    pub async fn live(&self, name: &str, draft: Value) -> String {
        let id = self.create(name, draft).await;
        let (status, v) = self.post(&format!("/api/workflows/{id}/activate")).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        id
    }

    pub async fn runs(&self, workflow: &str) -> Vec<Value> {
        let (_, v) = self.get(&format!("/api/runs?workflow={workflow}")).await;
        v.as_array().unwrap().clone()
    }

    /// Waits for the workflow's `n`th run to finish; newest first.
    pub async fn finished_runs(&self, workflow: &str, n: usize) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let runs = self.runs(workflow).await;
            if runs.len() >= n && runs.iter().all(|r| r["status"] != "running") {
                return runs;
            }
            assert!(Instant::now() < deadline, "no {n} finished runs: {runs:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    pub async fn run(&self, id: &str) -> Value {
        self.get(&format!("/api/runs/{id}")).await.1
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
