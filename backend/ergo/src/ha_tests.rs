//! The Home Assistant client against a fake server, on good days and bad.

use std::sync::atomic::Ordering;
use std::time::Duration;

use ergo_nodes::{ActionCall, HaCaller};
use serde_json::{Value, json};

use crate::ha::{Ha, websocket_url};
use crate::test_support::*;

fn call(service: &str) -> ActionCall {
    ActionCall {
        domain: "light".into(),
        service: service.into(),
        entity_ids: vec!["light.hall".into()],
        data: json!({}),
        return_response: false,
        workflow_id: "wf".into(),
    }
}

#[test]
fn odd_urls_are_refused_or_fixed_up() {
    assert_eq!(
        websocket_url("http://ha.local/base/").unwrap(),
        "ws://ha.local/base/api/websocket"
    );
    for bad in [
        "",
        "not a url",
        "ftp://ha.local",
        "homeassistant.local:8123",
    ] {
        assert!(websocket_url(bad).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn connects_and_loads_what_the_editor_needs() {
    let server = FakeHa::start(HaScript::default()).await;
    let ha = server.client().await;
    assert_eq!(ha.status().version.as_deref(), Some("2026.12.0"));
    assert_eq!(ha.tz(), chrono_tz::Europe::Athens);
    let ids: Vec<_> = ha.entities().into_iter().map(|e| e.entity_id).collect();
    assert_eq!(
        ids,
        ["light.hall", "select.mode"],
        "a state without an id is left out"
    );
    assert_eq!(ha.state("light.hall").unwrap()["state"], "off");
    assert!(ha.state("light.nope").is_none());

    // The action catalog is fetched once per connection.
    ha.services().await.unwrap();
    ha.services().await.unwrap();
    let asked = server.commands.lock().unwrap();
    let asked = asked.iter().filter(|c| c["type"] == "get_services");
    assert_eq!(asked.count(), 1);
}

#[tokio::test]
async fn states_follow_events() {
    let server = FakeHa::start(HaScript::default()).await;
    let ha = server.client().await;
    let mut events = ha.subscribe();
    server.change_state("light.hall", light("off", "a"), light("on", "b"));
    let ev = events.recv().await.unwrap();
    assert_eq!(ev.new_state.unwrap()["state"], "on");
    assert_eq!(ha.state("light.hall").unwrap()["state"], "on");
    assert!(ha.status().last_event_at.is_some());
    // A removed entity has no new state.
    server.change_state("light.hall", light("on", "b"), Value::Null);
    assert!(events.recv().await.unwrap().new_state.is_none());
    assert!(ha.state("light.hall").is_none());
}

#[tokio::test]
async fn actions_are_called_and_remembered_by_workflow() {
    let server = FakeHa::start(HaScript::default()).await;
    let ha = server.client().await;
    let result = ha.call_action(call("turn_on")).await.unwrap();
    let context = result["context"]["id"].as_str().unwrap();
    assert_eq!(ha.caused_by(context).as_deref(), Some("wf"));
    assert_eq!(ha.caused_by("someone else"), None);
    let sent = server.commands.lock().unwrap().last().unwrap().clone();
    assert_eq!(sent["target"], json!({ "entity_id": ["light.hall"] }));

    let e = ha.call_action(call("fail")).await.unwrap_err();
    assert_eq!(e, "the bulb is gone");
    ha.calls_settled(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn a_rejected_token_a_strange_server_and_a_refused_subscription_are_reported() {
    for (script, why) in [
        (
            HaScript {
                reject_auth: true,
                ..Default::default()
            },
            "authentication failed: Invalid access token",
        ),
        (
            HaScript {
                greeting: Some(json!({ "type": "hello" })),
                ..Default::default()
            },
            "unexpected greeting",
        ),
        (
            HaScript {
                refuse_subscribe: true,
                ..Default::default()
            },
            "subscribe failed",
        ),
    ] {
        let server = FakeHa::start(script).await;
        let ha = server.connecting_client();
        let error = eventually(why, || ha.status().error).await;
        assert!(error.contains(why), "{error}");
        let e = eventually("offline", || (!ha.status().connected).then_some(())).await;
        assert_eq!(e, ());
    }
}

#[tokio::test]
async fn without_a_token_it_says_so() {
    let (ha, rx) = Ha::new("http://127.0.0.1:1", None, chrono_tz::UTC).unwrap();
    tokio::spawn(ha.clone().run(rx));
    let error = eventually("an error", || ha.status().error).await;
    assert!(error.contains("ERGO_HA_TOKEN"), "{error}");
    let e = ha.call_action(call("turn_on")).await.unwrap_err();
    assert_eq!(e, "Home Assistant isn't connected");
}

#[tokio::test]
async fn it_reconnects_after_a_dropped_connection_or_a_garbled_frame() {
    let server = FakeHa::start(HaScript::default()).await;
    let ha = server.client().await;
    // A call that never gets its answer fails when the connection goes.
    let waiting = tokio::spawn({
        let ha = ha.clone();
        async move { ha.call_action(call("silent")).await }
    });
    eventually("the call was sent", || {
        server
            .services_called()
            .contains(&"silent".into())
            .then_some(())
    })
    .await;
    server.hang_up();
    assert_eq!(waiting.await.unwrap().unwrap_err(), "HA connection dropped");

    let started = std::time::Instant::now();
    for n in 2..=4 {
        eventually("reconnected", || {
            (server.connections.load(Ordering::SeqCst) >= n && ha.status().connected).then_some(())
        })
        .await;
        ha.call_action(call("turn_on")).await.unwrap();
        server.send("{ this is not JSON");
        eventually("dropped", || (!ha.status().connected).then_some(())).await;
    }
    // About a second each: a connection that worked is no reason to wait
    // longer and longer before the next one.
    let took = started.elapsed();
    assert!(took < Duration::from_millis(4500), "{took:?}");
}

#[tokio::test]
async fn frames_it_does_not_know_are_ignored() {
    let server = FakeHa::start(HaScript::default()).await;
    let ha = server.client().await;
    for frame in [
        "{}",
        "[]",
        "null",
        "{\"id\":3,\"type\":\"event\"}",
        "{\"id\":3,\"type\":\"event\",\"event\":{\"data\":{\"entity_id\":7}}}",
        "{\"id\":-1,\"type\":\"result\"}",
        "{\"id\":999,\"type\":\"result\",\"success\":true}",
        "{\"id\":2,\"type\":\"result\",\"result\":\"not a list\"}",
    ] {
        server.send(frame);
    }
    ha.call_action(call("turn_on")).await.unwrap();
    assert!(ha.status().connected);
    assert_eq!(server.connections.load(Ordering::SeqCst), 1);
}

/// A command nobody waits for any more must not reach HA later: a light that
/// turns on when the connection comes back, minutes after its run failed.
#[tokio::test]
async fn commands_given_up_on_are_never_sent() {
    let server = FakeHa::start(HaScript::default()).await;
    let (ha, rx) = Ha::new(&server.url, Some("token".into()), chrono_tz::UTC).unwrap();
    let msg = json!({ "type": "call_service", "domain": "light", "service": "too_late" });
    let gave_up = tokio::time::timeout(Duration::from_millis(20), ha.call(msg)).await;
    assert!(gave_up.is_err());

    tokio::spawn(ha.clone().run(rx));
    eventually("connected", || ha.status().connected.then_some(())).await;
    ha.call_action(call("turn_on")).await.unwrap();
    assert_eq!(server.services_called(), ["turn_on"]);
}

/// A Home Assistant that hangs keeps its connection open. ergo must notice,
/// or every state trigger is dead while everything looks fine.
#[tokio::test]
async fn a_home_assistant_that_hangs_is_noticed() {
    let server = FakeHa::start(HaScript {
        ignore_pings: true,
        ..Default::default()
    })
    .await;
    let ha = server.client().await;
    // From here the clock jumps ahead whenever nothing else is going on.
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    while ha.status().error.is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "never noticed"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert_eq!(ha.status().error.unwrap(), "HA stopped answering");
}

/// While Home Assistant starts, its port can accept a connection and then say
/// nothing. Waiting for ever would mean never connecting at all.
#[tokio::test]
async fn a_home_assistant_that_never_says_hello_is_given_up_on() {
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", silent.local_addr().unwrap());
    let (ha, rx) = Ha::new(&url, Some("token".into()), chrono_tz::UTC).unwrap();
    tokio::time::pause();
    tokio::spawn(ha.clone().run(rx));
    let started = tokio::time::Instant::now();
    while ha.status().error.is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "still waiting"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert!(ha.status().error.unwrap().contains("didn't answer"));
}
