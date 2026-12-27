//! The REST API, end to end against a real database and engine.

use axum::http::StatusCode;
use rumqttc::QoS;
use serde_json::{Value, json};

use crate::test_support::*;

const OK: StatusCode = StatusCode::OK;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const UNPROCESSABLE: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

/// By hand -> compose a text.
fn greeting() -> Value {
    json!({
        "nodes": [
            { "id": "t", "type": "trigger.manual" },
            { "id": "c", "type": "text.compose", "config": { "template": "hi at {{ trigger.time }}" } },
        ],
        "edges": [{ "from": "t", "to": "c" }],
    })
}

fn only(trigger: &str, config: Value) -> Value {
    json!({ "nodes": [{ "id": "t", "type": trigger, "config": config }] })
}

#[tokio::test]
async fn health_ignores_what_ergo_depends_on_and_ready_reports_it() {
    let app = App::offline().await;
    assert_eq!(app.get("/health").await, (OK, json!({ "status": "ok" })));
    let (status, v) = app.get("/ready").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(v["status"], "degraded");
    assert_eq!(v["checks"]["ha_websocket"]["ok"], false);
    assert_eq!(v["checks"]["database"]["ok"], true);
    assert_eq!(v["checks"]["mqtt"]["enabled"], false);
    assert_eq!(
        v["checks"]["mqtt"]["ok"], true,
        "MQTT that is off is no problem"
    );

    let (ha, broker) = (
        FakeHa::start(HaScript::default()).await,
        FakeBroker::healthy().await,
    );
    let app = App::with(ha.client().await, Some(broker.client().await)).await;
    let (status, v) = app.get("/ready").await;
    assert_eq!((status, &v["status"]), (OK, &json!("ok")));
    assert_eq!(v["checks"]["ha_websocket"]["ha_version"], "2026.12.0");
    assert_eq!(v["checks"]["scheduler"]["time_zone"], "Europe/Athens");
    assert_eq!(v["checks"]["mqtt"]["connected"], true);
}

#[tokio::test]
async fn a_workflow_from_first_draft_to_deletion() {
    let app = App::offline().await;
    let id = app.create("  Hall  ", greeting()).await;
    let path = format!("/api/workflows/{id}");

    let (_, v) = app.get(&path).await;
    assert_eq!(v["workflow"]["name"], "Hall", "names are trimmed");
    assert_eq!(v["workflow"]["active_version"], Value::Null);
    assert_eq!(v["issues"], json!([]));

    // Nothing to run until it is live.
    let (status, _) = app.post(&format!("{path}/run")).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (_, v) = app.post(&format!("{path}/activate")).await;
    assert_eq!(v["workflow"]["active_version"], 1);
    assert_eq!(v["workflow"]["dirty"], false);
    assert_eq!(v["workflow"]["manual_trigger"], "t");

    // A blank name keeps the old one; a changed draft isn't live yet.
    let (_, v) = app
        .send(
            "PUT",
            &path,
            json!({ "name": "  ", "draft": only("trigger.manual", json!({})) }),
        )
        .await;
    assert_eq!(v["workflow"]["name"], "Hall");
    assert_eq!(v["workflow"]["dirty"], true);

    // A live workflow has to be turned off first.
    let (status, _) = app.send("DELETE", &path, Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (_, v) = app.post(&format!("{path}/disable")).await;
    assert_eq!(v["workflow"]["enabled"], false);
    let (_, v) = app.post(&format!("{path}/enable")).await;
    assert_eq!(v["workflow"]["enabled"], true);
    app.post(&format!("{path}/disable")).await;
    assert_eq!(app.send("DELETE", &path, Value::Null).await.0, OK);
    assert_eq!(app.get("/api/workflows").await, (OK, json!([])));
}

#[tokio::test]
async fn unknown_ids_are_not_found_everywhere() {
    let app = App::offline().await;
    for (method, path) in [
        ("GET", "/api/workflows/nope"),
        ("PUT", "/api/workflows/nope"),
        ("DELETE", "/api/workflows/nope"),
        ("POST", "/api/workflows/nope/activate"),
        ("POST", "/api/workflows/nope/enable"),
        ("POST", "/api/workflows/nope/disable"),
        ("POST", "/api/workflows/nope/run"),
        ("POST", "/api/workflows/nope/duplicate"),
        ("GET", "/api/runs/nope"),
        ("GET", "/api/db/tables/nope"),
        ("GET", "/api/db/tables/sqlite_master"),
        ("DELETE", "/api/push/subscriptions/nope"),
        ("GET", "/api/nope"),
    ] {
        let (status, _) = app.send(method, path, json!({})).await;
        assert_eq!(status, NOT_FOUND, "{method} {path}");
    }
}

/// Whatever is sent, the answer is a 2xx or 4xx: never a 5xx, never a hang.
#[tokio::test]
async fn broken_and_hostile_requests_are_refused_not_fatal() {
    let app = App::offline().await;
    let id = app.create("Hall", greeting()).await;
    let deep = "[".repeat(100_000);
    let nested = format!(
        "{{\"name\":\"x\",\"draft\":{{\"nodes\":[{{\"id\":\"a\",\"type\":\"b\",\"config\":{}{}}}]}}}}",
        "[".repeat(5_000),
        "]".repeat(5_000)
    );
    let bodies = [
        "",
        "{",
        "null",
        "[]",
        "\"x\"",
        "{\"name\": 7}",
        "{\"name\": null}",
        "{\"name\":\"x\",\"draft\":7}",
        "{\"name\":\"x\",\"draft\":{\"nodes\":[{}]}}",
        "{\"name\":\"x\",\"draft\":{\"mode\":\"parallel\"}}",
        "{\"cron\":\"\"}",
        "{\"cron\":\"99 99 99 99 99\"}",
        "{\"topic\":\"\\u0000\"}",
        "\u{0}\u{1}",
        &deep,
        &nested,
    ];
    let run = format!("/api/workflows/{id}/run");
    for path in [
        "/api/workflows",
        "/api/import",
        "/api/cron/preview",
        "/api/mqtt/publish",
        "/api/mqtt/watch",
        "/api/push/subscriptions",
        &run,
    ] {
        for body in bodies {
            let (status, text) = app
                .raw("POST", path, Some("application/json"), body.to_string())
                .await;
            assert!(
                status.is_client_error() || status.is_success(),
                "{path} {:.60} -> {status} {text}",
                body
            );
        }
        let (status, _) = app.raw("POST", path, None, "name=x").await;
        assert!(!status.is_server_error(), "{path} without a content type");
    }
    for path in [
        "/api/runs?limit=-1",
        "/api/runs?limit=99999999999999999999",
        "/api/runs?workflow=%27%20OR%201%3D1%20--",
        "/api/runs/%00",
        "/api/workflows/..%2f..%2fetc%2fpasswd",
        "/api/workflows/%F0%9F%92%A1",
        "/api/export?ids=,,,",
        "/api/export?include_secrets=maybe",
        "/api/db/tables/runs%22%3B%20DROP%20TABLE%20runs%3B--",
        "/api/db/tables/runs?limit=-5&offset=-5",
        "/api/db/tables/runs?limit=9223372036854775807&offset=9223372036854775807",
        "/api/mqtt/messages?after=x",
    ] {
        let (status, text) = app.get(path).await;
        assert!(!status.is_server_error(), "{path} -> {status} {text}");
    }
    // An oversized upload is cut off, not read into memory.
    let huge = format!("{{\"name\":\"{}\"}}", "x".repeat(20 * 1024 * 1024));
    let (status, _) = app
        .raw("POST", "/api/workflows", Some("application/json"), huge)
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    // And ergo still works.
    assert_eq!(app.get(&format!("/api/workflows/{id}")).await.0, OK);
    assert!(app.get("/api/db/tables/runs").await.0.is_success());
}

#[tokio::test]
async fn a_workflow_needs_a_name() {
    let app = App::offline().await;
    let (status, v) = app
        .send("POST", "/api/workflows", json!({ "name": "  " }))
        .await;
    assert_eq!(
        (status, v),
        (UNPROCESSABLE, json!({ "error": "name is required" }))
    );
}

#[tokio::test]
async fn unfinished_workflows_cannot_go_live() {
    let app = App::offline().await;
    let id = app
        .create(
            "Half done",
            json!({
                "nodes": [{ "id": "t", "type": "trigger.manual" }, { "id": "c", "type": "text.compose" }],
                "edges": [{ "from": "t", "to": "c" }],
            }),
        )
        .await;
    let (status, v) = app.post(&format!("/api/workflows/{id}/activate")).await;
    assert_eq!(status, UNPROCESSABLE);
    assert_eq!(v["issues"][0]["node"], "c");

    // But it can be tried out, up to the unfinished step.
    let (status, v) = app
        .send(
            "POST",
            &format!("/api/workflows/{id}/run"),
            json!({ "draft": true }),
        )
        .await;
    assert_eq!(status, OK, "{v}");
    let runs = app.finished_runs(&id, 1).await;
    assert_eq!(runs[0]["status"], "failed");
    assert_eq!(runs[0]["version"], 0);
}

#[tokio::test]
async fn a_graph_that_loops_cannot_even_be_tried() {
    let app = App::offline().await;
    let mut draft = greeting();
    draft["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "id": "d", "type": "text.compose", "config": { "template": "x" } }));
    draft["edges"] = json!([
        { "from": "t", "to": "c" }, { "from": "c", "to": "d" }, { "from": "d", "to": "c" }
    ]);
    let id = app.create("Loop", draft).await;
    let body = json!({ "draft": true });
    let (status, v) = app
        .send("POST", &format!("/api/workflows/{id}/run"), body)
        .await;
    assert_eq!(status, UNPROCESSABLE, "{v}");
}

#[tokio::test]
async fn a_live_run_is_recorded_step_by_step() {
    let app = App::offline().await;
    let id = app.live("Hall", greeting()).await;
    let (_, v) = app.post(&format!("/api/workflows/{id}/run")).await;
    assert_eq!(v["outcome"], "started");
    app.finished_runs(&id, 1).await;
    let v = app.run(v["run_id"].as_str().unwrap()).await;
    assert_eq!(v["run"]["status"], "success");
    assert_eq!(v["run"]["trigger"]["kind"], "manual");
    assert_eq!(v["nodes"].as_array().unwrap().len(), 2);
    let (_, list) = app.get("/api/workflows").await;
    assert_eq!(list[0]["last_run"]["status"], "success");
}

#[tokio::test]
async fn a_second_run_is_skipped_while_one_is_in_progress() {
    let app = App::offline().await;
    let id = app
        .live(
            "Slow",
            json!({
                "nodes": [
                    { "id": "t", "type": "trigger.manual" },
                    { "id": "d", "type": "flow.delay", "config": { "amount": 1, "unit": "seconds" } },
                ],
                "edges": [{ "from": "t", "to": "d" }],
            }),
        )
        .await;
    let run = format!("/api/workflows/{id}/run");
    assert_eq!(app.post(&run).await.1["outcome"], "started");
    let (_, v) = app.post(&run).await;
    assert_eq!(v["outcome"], "skipped");
    assert_eq!(v["reason"], "already running");
    let runs = app.finished_runs(&id, 2).await;
    let of = |s: &str| runs.iter().filter(|r| r["status"] == s).count();
    assert_eq!((of("success"), of("skipped")), (1, 1));
}

#[tokio::test]
async fn runs_started_by_hand_simulate_their_trigger() {
    let (ha, broker) = (
        FakeHa::start(HaScript::default()).await,
        FakeBroker::healthy().await,
    );
    let mqtt = broker.client().await;
    let app = App::with(ha.client().await, Some(mqtt.clone())).await;
    async fn trigger(app: &App, draft: Value) -> Value {
        let id = app.create("x", draft).await;
        let path = format!("/api/workflows/{id}/run");
        let (_, v) = app.send("POST", &path, json!({ "draft": true })).await;
        app.finished_runs(&id, 1).await;
        app.run(v["run_id"].as_str().unwrap()).await["run"]["trigger"].clone()
    }

    let t = trigger(
        &app,
        only("trigger.state", json!({ "entity_id": "light.hall" })),
    )
    .await;
    assert_eq!((&t["to"], &t["simulated"]), (&json!("off"), &json!(true)));
    let t = trigger(&app, only("trigger.cron", json!({ "cron": "0 7 * * *" }))).await;
    assert_eq!(t["kind"], "cron");
    assert!(t["scheduled_iso"].is_string());

    // An MQTT trigger replays the newest message it would have fired on.
    let on = |topic: &str| only("trigger.mqtt", json!({ "topic": topic }));
    let t = trigger(&app, on("home/door")).await;
    assert_eq!(
        (&t["topic"], &t["payload"]),
        (&json!("home/door"), &json!(""))
    );
    let t = trigger(&app, on("home/#")).await;
    assert_eq!(
        t["topic"], "",
        "a wildcard says nothing about the real topic"
    );
    broker.deliver("home/door", b"{\"open\":true}", QoS::AtMostOnce, false);
    eventually("the message arrived", || mqtt.latest_received("home/#")).await;
    let t = trigger(&app, on("home/#")).await;
    assert_eq!(t["json"], json!({ "open": true }));
}

#[tokio::test]
async fn a_run_starts_from_a_trigger_and_nothing_else() {
    let app = App::offline().await;
    let id = app.create("Hall", greeting()).await;
    let path = format!("/api/workflows/{id}/run");
    for node in ["c", "nope"] {
        let body = json!({ "draft": true, "node": node });
        assert_eq!(
            app.send("POST", &path, body).await.0,
            UNPROCESSABLE,
            "{node}"
        );
    }
    let empty = app.create("Empty", json!({})).await;
    let path = format!("/api/workflows/{empty}/run");
    let (status, v) = app.send("POST", &path, json!({ "draft": true })).await;
    assert_eq!(status, UNPROCESSABLE, "{v}");
}

#[tokio::test]
async fn exports_come_back_in_through_import() {
    let app = App::offline().await;
    let secret = json!({ "nodes": [
        { "id": "t", "type": "trigger.manual" },
        { "id": "dl", "type": "http.download", "config": {
            "url": "https://x.io", "auth": { "type": "bearer", "token": "t-456" } } },
    ] });
    let feed = app.create("Feed", secret).await;
    app.create("Hall", greeting()).await;

    let (_, one) = app.get(&format!("/api/export?ids={feed}")).await;
    assert_eq!(one["workflows"].as_array().unwrap().len(), 1);
    assert!(!one.to_string().contains("t-456"), "secrets stay here");
    let (_, full) = app.get("/api/export?include_secrets=true").await;
    assert!(full.to_string().contains("t-456"));

    let (status, v) = app.send("POST", "/api/import", one.clone()).await;
    assert_eq!(status, OK, "{v}");
    assert_eq!(v["created"][0]["name"], "Feed (imported)");
    assert_eq!(v["created"][0]["missing_secrets"], 1);

    let refused = |change: &dyn Fn(&mut Value)| {
        let mut file = one.clone();
        change(&mut file);
        file
    };
    for (file, why) in [
        (json!({ "a": 1 }), "isn't an ergo export"),
        (
            refused(&|f| f["format"] = json!("other")),
            "isn't an ergo export",
        ),
        (refused(&|f| f["version"] = json!(99)), "newer ergo"),
        (
            refused(&|f| f["workflows"][0]["name"] = json!(" ")),
            "needs a name",
        ),
    ] {
        let (status, v) = app.send("POST", "/api/import", file).await;
        assert_eq!(status, UNPROCESSABLE);
        assert!(v["error"].as_str().unwrap().contains(why), "{v}");
    }
    let (_, list) = app.get("/api/workflows").await;
    assert_eq!(
        list.as_array().unwrap().len(),
        3,
        "a refused file adds nothing"
    );
}

#[tokio::test]
async fn duplicates_are_drafts() {
    let app = App::offline().await;
    let id = app.live("Hall", greeting()).await;
    let (_, v) = app.post(&format!("/api/workflows/{id}/duplicate")).await;
    assert_eq!(v["workflow"]["name"], "Hall (copy)");
    assert_eq!(v["workflow"]["active_version"], Value::Null);
}

#[tokio::test]
async fn the_editor_gets_steps_entities_and_actions() {
    let ha = FakeHa::start(HaScript::default()).await;
    let app = App::with(ha.client().await, None).await;
    let (_, nodes) = app.get("/api/nodes").await;
    let types: Vec<_> = nodes
        .as_array()
        .unwrap()
        .iter()
        .map(|n| &n["type"])
        .collect();
    assert!(types.contains(&&json!("ha.action")));
    assert!(!types.contains(&&json!("mqtt.publish")), "MQTT is off");
    let (_, entities) = app.get("/api/entities").await;
    assert_eq!(entities[0]["name"], "Hall");
    assert_eq!(entities[1]["options"], json!(["eco", "boost"]));
    let (_, actions) = app.get("/api/ha/actions").await;
    assert!(actions["light"]["toggle"].is_object());

    let (status, _) = App::offline().await.get("/api/ha/actions").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn cron_previews() {
    let app = App::offline().await;
    let preview = |cron: &str| app.send("POST", "/api/cron/preview", json!({ "cron": cron }));
    let (_, v) = preview("0 7 * * 1-5").await;
    assert_eq!(v["next"].as_array().unwrap().len(), 5);
    assert_eq!(v["time_zone"], "UTC");
    assert_eq!(preview("every day").await.0, UNPROCESSABLE);
    // 30 February parses, and never comes.
    let started = std::time::Instant::now();
    let (status, _) = preview("0 0 30 2 *").await;
    assert!(!status.is_server_error());
    assert!(started.elapsed().as_secs() < 5);
}

#[tokio::test]
async fn the_database_page_reads_and_masks() {
    let app = App::offline().await;
    let (_, v) = app.get("/api/db/tables").await;
    assert_eq!(v["retention"], json!({ "days": 7, "max_runs": 1000 }));
    for i in 0..3 {
        app.create(&format!("w{i}"), json!({})).await;
    }
    let (_, page) = app.get("/api/db/tables/workflows?limit=2&offset=1").await;
    assert_eq!(
        (page["total"].as_i64(), page["limit"].as_i64()),
        (Some(3), Some(2))
    );
    assert_eq!(page["rows"].as_array().unwrap().len(), 2);
    assert_eq!(page["rows"][0][1], "w1", "newest first");

    // A live workflow's password is masked in every table that holds it.
    app.live(
        "Feed",
        json!({
            "nodes": [
                { "id": "t", "type": "trigger.manual" },
                { "id": "dl", "type": "http.download", "config": {
                    "url": "http://127.0.0.1:1/", "auth": { "type": "bearer", "token": "t-456" } } },
            ],
            "edges": [{ "from": "t", "to": "dl" }],
        }),
    )
    .await;
    for table in ["workflows", "workflow_versions"] {
        let (_, page) = app.get(&format!("/api/db/tables/{table}")).await;
        let text = page.to_string();
        assert!(text.contains("dl") && !text.contains("t-456"), "{table}");
    }
}

#[tokio::test]
async fn mqtt_routes_answer_404_while_mqtt_is_off() {
    let app = App::offline().await;
    assert_eq!(app.get("/api/mqtt/messages").await.0, NOT_FOUND);
    for (method, path, body) in [
        ("DELETE", "/api/mqtt/messages", json!({})),
        ("POST", "/api/mqtt/watch", json!({ "filter": "a/#" })),
        ("POST", "/api/mqtt/publish", json!({ "topic": "a" })),
    ] {
        assert_eq!(app.send(method, path, body).await.0, NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn the_mqtt_page_publishes_watches_and_clears() {
    let broker = FakeBroker::healthy().await;
    let (ha, _) = crate::ha::Ha::new("http://localhost:8123", None, chrono_tz::UTC).unwrap();
    let app = App::with(ha, Some(broker.client().await)).await;

    for topic in ["", " ", "home/#", "home/+/x"] {
        let (status, _) = app
            .send("POST", "/api/mqtt/publish", json!({ "topic": topic }))
            .await;
        assert_eq!(status, UNPROCESSABLE, "{topic:?}");
    }
    let body = json!({ "topic": " a/b ", "payload": "hi", "qos": 9, "retain": true });
    let (_, v) = app.send("POST", "/api/mqtt/publish", body).await;
    assert_eq!(v["published"], "a/b");
    broker
        .wait_for(Seen::Publish("a/b".into(), b"hi".into(), 2, true))
        .await;

    let watch = |filter: Value| app.send("POST", "/api/mqtt/watch", json!({ "filter": filter }));
    assert_eq!(watch(json!("a/#/b")).await.0, UNPROCESSABLE);
    assert_eq!(watch(json!(" home/# ")).await.1["filter"], "home/#");
    broker.wait_for(Seen::Subscribe("home/#".into())).await;
    let (_, page) = app.get("/api/mqtt/messages?after=0").await;
    assert_eq!(page["filter"], "home/#");
    assert_eq!(page["messages"][0]["direction"], "sent");
    assert_eq!(watch(json!("  ")).await.1["filter"], Value::Null);

    app.send("DELETE", "/api/mqtt/messages", Value::Null).await;
    let (_, page) = app.get("/api/mqtt/messages").await;
    assert_eq!(page["messages"], json!([]));
}

#[tokio::test]
async fn browsers_turn_notifications_on_and_off() {
    let app = App::offline().await;
    let sub = |name: &str, endpoint: &str| {
        json!({ "name": name, "subscription": {
            "endpoint": endpoint, "keys": { "p256dh": "not a key", "auth": "x" } } })
    };
    let subscribe = |body: Value| app.send("POST", "/api/push/subscriptions", body);
    assert_eq!(subscribe(sub("x", "http://plain")).await.0, UNPROCESSABLE);

    let (_, v) = subscribe(sub(" ", "https://127.0.0.1:1/a")).await;
    let id = v["id"].as_str().unwrap().to_string();
    // The same browser again: renamed, not added twice; cut by character.
    let (_, v) = subscribe(sub(&"é".repeat(100), "https://127.0.0.1:1/a")).await;
    assert_eq!(v["id"], id.as_str());
    let (_, info) = app.get("/api/push").await;
    assert_eq!(info["subscriptions"].as_array().unwrap().len(), 1);
    assert_eq!(info["subscriptions"][0]["name"], "é".repeat(60));
    assert!(!info.to_string().contains("not a key"));

    let (status, v) = app
        .post(&format!("/api/push/subscriptions/{id}/test"))
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{v}");
    let (status, _) = app.post("/api/push/subscriptions/nope/test").await;
    assert_eq!(status, UNPROCESSABLE);

    let path = format!("/api/push/subscriptions/{id}");
    assert_eq!(app.send("DELETE", &path, Value::Null).await.0, OK);
    let (_, info) = app.get("/api/push").await;
    assert_eq!(info["subscriptions"], json!([]));
}
