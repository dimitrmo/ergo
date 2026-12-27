//! The MQTT client against a fake broker.

use std::time::Duration;

use ergo_nodes::MqttPublisher;
use rumqttc::{ConnectReturnCode, QoS};
use serde_json::json;
use wiremock::matchers::{header, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::mqtt::{Broker, Mqtt};
use crate::test_support::*;

const WAIT: Duration = Duration::from_secs(5);

#[test]
fn credentials_in_the_url_are_decoded() {
    // `@`, `/`, `%` and spaces can only be written percent-encoded in a URL.
    let b = Broker::parse("mqtt://my%20user:p%40ss%2Fw%25rd@host").unwrap();
    assert_eq!(b.username.as_deref(), Some("my user"));
    assert_eq!(b.password.as_deref(), Some("p@ss/w%rd"));
}

#[test]
fn odd_broker_urls_are_refused() {
    for bad in [
        "",
        "host:1883",
        "mqtt://",
        "http://host",
        "mqtt://host:99999",
    ] {
        assert!(Broker::parse(bad).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn logs_in_with_its_credentials() {
    let broker = FakeBroker::healthy().await;
    let address = Broker {
        username: Some("u".into()),
        password: Some("p".into()),
        ..broker.address()
    };
    let mqtt = Mqtt::connect(address, WAIT).await.unwrap();
    assert!(mqtt.status().connected && mqtt.status().configured);
    assert_eq!(
        broker.seen()[0],
        Seen::Connect(Some(("u".into(), "p".into())))
    );
}

#[tokio::test]
async fn a_broker_that_refuses_or_is_not_there_is_an_error() {
    let broker = FakeBroker::start(ConnectReturnCode::NotAuthorized).await;
    let e = Mqtt::connect(broker.address(), WAIT).await.err().unwrap();
    assert!(e.contains("couldn't connect to 127.0.0.1"), "{e}");

    let nobody = Broker::parse("mqtt://127.0.0.1:1").unwrap();
    let e = Mqtt::connect(nobody, Duration::from_millis(300)).await;
    assert!(e.err().unwrap().contains("couldn't connect"));

    // Something that accepts the connection and never says a word.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("mqtt://{}", silent.local_addr().unwrap());
    let e = Mqtt::connect(Broker::parse(&url).unwrap(), Duration::from_millis(300)).await;
    assert!(e.err().unwrap().contains("didn't answer"));
}

#[tokio::test]
async fn publishes_at_every_qos_and_keeps_a_record() {
    let broker = FakeBroker::healthy().await;
    let mqtt = broker.client().await;
    for qos in 0..=2 {
        let topic = format!("t/{qos}");
        mqtt.publish(&topic, b"x".into(), qos, qos == 1)
            .await
            .unwrap();
        broker
            .wait_for(Seen::Publish(topic, b"x".into(), qos, qos == 1))
            .await;
    }
    let page = mqtt.messages(1);
    assert_eq!((page.seq, page.messages.len()), (3, 2), "only what is new");
    assert!(mqtt.latest_received("t/#").is_none(), "sent isn't received");
    mqtt.clear();
    assert!(mqtt.messages(0).messages.is_empty());
}

#[tokio::test]
async fn the_log_of_messages_stays_bounded() {
    let broker = FakeBroker::healthy().await;
    let mqtt = broker.client().await;
    for _ in 0..1100 {
        mqtt.publish("flood", vec![], 0, false).await.unwrap();
    }
    assert_eq!(mqtt.messages(0).messages.len(), 1000);
}

#[tokio::test]
async fn watching_changes_the_subscription() {
    let broker = FakeBroker::healthy().await;
    let mqtt = broker.client().await;
    let watch = |f: Option<&str>| mqtt.watch(f.map(str::to_string));
    assert!(watch(Some("a/#/b")).await.is_err());
    watch(Some("a/#")).await.unwrap();
    watch(Some("a/#")).await.unwrap();
    watch(Some("b/#")).await.unwrap();
    watch(None).await.unwrap();
    broker.wait_for(Seen::Unsubscribe("b/#".into())).await;
    assert_eq!(
        broker.seen()[1..],
        [
            Seen::Subscribe("a/#".into()),
            Seen::Unsubscribe("a/#".into()),
            Seen::Subscribe("b/#".into()),
            Seen::Unsubscribe("b/#".into()),
        ]
    );
}

#[tokio::test]
async fn triggers_subscribe_to_no_more_than_they_need() {
    let broker = FakeBroker::healthy().await;
    let mqtt = broker.client().await;
    let want = |f: &[&str]| mqtt.set_trigger_filters(f.iter().map(|s| s.to_string()));
    want(&["home/#", "home/door", "car/door"]);
    broker.wait_for(Seen::Subscribe("home/#".into())).await;
    broker.wait_for(Seen::Subscribe("car/door".into())).await;
    // The page watches what a trigger needs too: one subscription, which
    // stays for the page when the trigger goes.
    mqtt.watch(Some("home/#".into())).await.unwrap();
    want(&["home/door"]);
    broker.wait_for(Seen::Unsubscribe("car/door".into())).await;
    broker.wait_for(Seen::Subscribe("home/door".into())).await;
    let seen = broker.seen();
    let count = |s: Seen| seen.iter().filter(|x| **x == s).count();
    assert_eq!(count(Seen::Subscribe("home/#".into())), 1);
    assert_eq!(count(Seen::Unsubscribe("home/#".into())), 0);
}

#[tokio::test]
async fn overlapping_subscriptions_deliver_a_message_once() {
    let broker = FakeBroker::healthy().await;
    let mqtt = broker.client().await;
    let mut incoming = mqtt.subscribe();
    mqtt.set_trigger_filters(["home/+/state".into()]);
    mqtt.watch(Some("home/#".into())).await.unwrap();
    broker.wait_for(Seen::Subscribe("home/#".into())).await;
    // The broker sends a copy per subscription.
    broker.deliver("home/door/state", b"open", QoS::AtLeastOnce, false);
    broker.deliver("home/door/state", b"open", QoS::AtLeastOnce, false);
    broker.deliver("home/door/state", b"shut", QoS::ExactlyOnce, true);
    let first = incoming.recv().await.unwrap();
    assert_eq!((first.payload.as_slice(), first.qos), (&b"open"[..], 1));
    let second = incoming.recv().await.unwrap();
    assert_eq!((second.payload.as_slice(), second.qos), (&b"shut"[..], 2));
    assert!(second.retain);
    assert_eq!(mqtt.latest_received("home/#").unwrap().payload, "shut");
}

/// Brokers restart. ergo has to come back by itself, and listen again.
#[tokio::test]
async fn it_reconnects_and_renews_its_subscriptions() {
    let broker = FakeBroker::healthy().await;
    let mqtt = broker.client().await;
    mqtt.set_trigger_filters(["home/#".into()]);
    mqtt.watch(Some("car/#".into())).await.unwrap();
    broker.wait_for(Seen::Subscribe("car/#".into())).await;
    broker.hang_up();
    eventually("the loss was noticed", || {
        (!mqtt.status().connected).then_some(())
    })
    .await;
    assert!(mqtt.status().error.is_some());
    let e = mqtt.publish("a", vec![], 0, false).await.unwrap_err();
    assert_eq!(e, "MQTT broker not connected");

    eventually("reconnected", || mqtt.status().connected.then_some(())).await;
    assert!(mqtt.status().error.is_none());
    eventually("subscribed again", || {
        let seen = broker.seen();
        ["home/#", "car/#"]
            .iter()
            .all(|f| {
                let sub = Seen::Subscribe(f.to_string());
                seen.iter().filter(|s| **s == sub).count() == 2
            })
            .then_some(())
    })
    .await;
}

#[tokio::test]
async fn turned_off_it_refuses_politely() {
    let mqtt = Mqtt::disabled(Some("off".into()));
    assert!(!mqtt.status().configured);
    assert!(mqtt.publish("a", vec![], 0, false).await.is_err());
    assert!(mqtt.watch(Some("a".into())).await.is_err());
    mqtt.set_trigger_filters(["a".into()]);
}

#[tokio::test]
async fn asks_the_supervisor_for_the_broker() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let answer = |status: u16, body: serde_json::Value| async move {
        let server = MockServer::start().await;
        Mock::given(path("/services/mqtt"))
            .and(header("authorization", "Bearer tok"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&server)
            .await;
        Broker::discover_at(&server.uri(), "tok").await
    };
    let full = json!({ "data": { "host": "core-mosquitto", "port": 1884, "username": "u", "password": "p" } });
    let b = answer(200, full).await.unwrap().unwrap();
    assert_eq!((b.host.as_str(), b.port), ("core-mosquitto", 1884));
    assert_eq!(b.password.as_deref(), Some("p"));

    let b = answer(200, json!({ "data": { "host": "h", "port": 70000 } })).await;
    assert_eq!(b.unwrap().unwrap().port, 1883, "an impossible port");
    for (status, body) in [
        (400, json!({ "result": "error" })),
        (200, json!({})),
        (200, json!({ "data": { "host": "h", "ssl": true } })),
    ] {
        assert_eq!(answer(status, body.clone()).await.unwrap(), None, "{body}");
    }
    assert!(
        Broker::discover_at("http://127.0.0.1:1", "tok")
            .await
            .is_err()
    );
}
