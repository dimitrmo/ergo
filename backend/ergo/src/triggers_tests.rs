//! What starts a run, and what must not.

use rumqttc::QoS;
use serde_json::{Value, json};

use crate::test_support::*;

fn on_state(config: Value) -> Value {
    json!({ "nodes": [{ "id": "t", "type": "trigger.state", "label": "door", "config": config }] })
}

async fn with_ha() -> (FakeHa, App) {
    let server = FakeHa::start(HaScript::default()).await;
    let app = App::with(server.client().await, None).await;
    (server, app)
}

#[tokio::test]
async fn a_state_change_starts_a_run() {
    let (ha, app) = with_ha().await;
    let id = app
        .live("Hall", on_state(json!({ "entity_id": " light.hall " })))
        .await;
    ha.change_state("light.hall", light("off", "a"), light("on", "b"));
    let runs = app.finished_runs(&id, 1).await;
    let t = &runs[0]["trigger"];
    assert_eq!((&t["from"], &t["to"]), (&json!("off"), &json!("on")));
    assert_eq!(t["id"], "door");
    assert_eq!(t["to_state"]["attributes"]["friendly_name"], "Hall");
}

#[tokio::test]
async fn from_and_to_narrow_it_down() {
    let (ha, app) = with_ha().await;
    let config = json!({ "entity_id": "light.hall", "from": "off", "to": "on" });
    let id = app.live("Hall", on_state(config)).await;
    ha.change_state("light.hall", light("on", "a"), light("off", "b"));
    ha.change_state("light.hall", light("unavailable", "a"), light("on", "b"));
    // Only attributes changed.
    ha.change_state("light.hall", light("on", "a"), light("on", "b"));
    ha.change_state("light.other", light("off", "a"), light("on", "b"));
    ha.change_state("light.hall", light("on", "a"), Value::Null);
    settle().await;
    assert!(app.runs(&id).await.is_empty());
    ha.change_state("light.hall", light("off", "a"), light("on", "b"));
    app.finished_runs(&id, 1).await;
}

#[tokio::test]
async fn only_live_and_enabled_workflows_fire() {
    let (ha, app) = with_ha().await;
    let config = json!({ "entity_id": "light.hall" });
    let draft = app.create("Draft", on_state(config.clone())).await;
    let off = app.live("Off", on_state(config.clone())).await;
    app.post(&format!("/api/workflows/{off}/disable")).await;
    let on = app.live("On", on_state(config)).await;
    ha.change_state("light.hall", light("off", "a"), light("on", "b"));
    app.finished_runs(&on, 1).await;
    assert!(app.runs(&draft).await.is_empty());
    assert!(app.runs(&off).await.is_empty());
    // Back on, without going live again.
    app.post(&format!("/api/workflows/{off}/enable")).await;
    ha.change_state("light.hall", light("on", "a"), light("off", "b"));
    app.finished_runs(&off, 1).await;
}

/// A workflow that toggles the light it listens to would run for ever.
#[tokio::test]
async fn a_workflow_does_not_trigger_itself_but_does_trigger_others() {
    let (ha, app) = with_ha().await;
    let listens = json!({ "entity_id": "light.hall" });
    let toggles = app
        .live(
            "Toggles",
            json!({
                "nodes": [
                    { "id": "t", "type": "trigger.state", "config": listens },
                    { "id": "a", "type": "ha.action", "config": {
                        "action": "light.toggle", "entity_id": "light.hall" } },
                ],
                "edges": [{ "from": "t", "to": "a" }],
            }),
        )
        .await;
    let other = app.live("Other", on_state(listens)).await;
    ha.change_state("light.hall", light("on", "a"), light("off", "by hand"));
    // The change by hand, and the one the first workflow made.
    app.finished_runs(&other, 2).await;
    settle().await;
    let runs = app.finished_runs(&toggles, 1).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0]["status"], "success", "{runs:?}");
}

#[tokio::test]
async fn schedules_fire_and_stop_with_their_workflow() {
    let app = App::offline().await;
    let every_second = json!({ "nodes": [
        { "id": "t", "type": "trigger.cron", "config": { "cron": "* * * * * *" } } ] });
    let id = app.live("Tick", every_second).await;
    let runs = app.finished_runs(&id, 2).await;
    assert_eq!(runs[0]["trigger"]["kind"], "cron");
    assert_ne!(
        runs[0]["trigger"]["scheduled_iso"],
        runs[1]["trigger"]["scheduled_iso"]
    );
    app.post(&format!("/api/workflows/{id}/disable")).await;
    let n = app.runs(&id).await.len();
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(app.runs(&id).await.len(), n);
}

/// Bad settings in one live workflow don't stop the others from loading.
#[tokio::test]
async fn unusable_triggers_are_skipped() {
    let broker = FakeBroker::healthy().await;
    let server = FakeHa::start(HaScript::default()).await;
    let app = App::with(server.client().await, Some(broker.client().await)).await;
    // Straight into the database: the API would refuse to make this live.
    let broken = graph(json!({ "nodes": [
        { "id": "1", "type": "trigger.cron", "config": { "cron": "whenever" } },
        { "id": "2", "type": "trigger.cron" },
        { "id": "3", "type": "trigger.state", "config": { "entity_id": " " } },
        { "id": "4", "type": "trigger.state", "config": 7 },
        { "id": "5", "type": "trigger.mqtt", "config": { "topic": "a/#/b" } },
        { "id": "6", "type": "trigger.mqtt" },
        { "id": "7", "type": "trigger.unknown" },
        { "id": "8", "type": "trigger.cron", "config": { "cron": "0 0 30 2 *" } },
    ] }));
    app.state
        .db
        .create_workflow("broken", "Broken", &broken)
        .unwrap();
    app.state.db.activate("broken", &broken).unwrap();
    let id = app
        .live("Fine", on_state(json!({ "entity_id": "light.hall" })))
        .await;
    server.change_state("light.hall", light("off", "a"), light("on", "b"));
    app.finished_runs(&id, 1).await;
    assert!(app.runs("broken").await.is_empty());
}

#[tokio::test]
async fn mqtt_messages_start_runs() {
    let broker = FakeBroker::healthy().await;
    let server = FakeHa::start(HaScript::default()).await;
    let app = App::with(server.client().await, Some(broker.client().await)).await;
    let on = |config: Value| json!({ "nodes": [{ "id": "t", "type": "trigger.mqtt", "config": config }] });
    let any = app.live("Any", on(json!({ "topic": "home/+" }))).await;
    let pressed = app
        .live(
            "Press",
            on(json!({ "topic": "home/button", "payload": "press" })),
        )
        .await;
    broker.wait_for(Seen::Subscribe("home/+".into())).await;

    // Retained: old news that comes with subscribing.
    broker.deliver("home/button", b"press", QoS::AtMostOnce, true);
    broker.deliver("garden/button", b"press", QoS::AtMostOnce, false);
    broker.deliver("home/button", b"{\"n\":1}", QoS::AtLeastOnce, false);
    let runs = app.finished_runs(&any, 1).await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["trigger"]["json"], json!({ "n": 1 }));
    assert!(app.runs(&pressed).await.is_empty(), "another payload");

    broker.deliver("home/button", b"press", QoS::AtMostOnce, false);
    app.finished_runs(&pressed, 1).await;
    app.finished_runs(&any, 2).await;
    // Not text, not JSON: still a run.
    broker.deliver("home/x", &[0xff, 0xfe], QoS::AtMostOnce, false);
    let runs = app.finished_runs(&any, 3).await;
    assert_eq!(runs[0]["trigger"]["json"], Value::Null);
}
