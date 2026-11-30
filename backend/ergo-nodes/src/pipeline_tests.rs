//! Tests for the Data nodes, alone and as the doc's RSS pipeline.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ergo_core::{
    Engine, ErrorKind, Graph, NodeExecutor, NodeRecord, RunCtx, RunRequest, RunSink, RunStart,
    RunStatus, TempSpace,
};
use serde_json::{Value, json};
use wiremock::matchers::{body_json, body_string, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::*;

const FEED: &str = r#"<?xml version="1.0"?>
<rss version="2.0">
  <channel>
    <title>Blog &amp; news</title>
    <item><title>Rust 2.0</title><link>https://e.x/1</link><category>rust</category><pubDate>Mon</pubDate></item>
    <item><title>Gardening</title><link>https://e.x/2</link><category>home</category><pubDate>Tue</pubDate></item>
    <item><title><![CDATA[Async <3]]></title><link>https://e.x/3</link><category>rust</category><pubDate>Wed</pubDate></item>
  </channel>
</rss>"#;

fn ctx_parts() -> (Value, Value) {
    (json!({ "time": "2026-09-29 07:00" }), json!({}))
}

#[test]
fn xml_maps_to_json() {
    let v = XmlParser.parse(FEED.as_bytes(), &json!({})).unwrap();
    assert_eq!(v["rss"]["@version"], "2.0");
    assert_eq!(v["rss"]["channel"]["title"], "Blog & news");
    let items = v["rss"]["channel"]["item"].as_array().unwrap();
    assert_eq!(items.len(), 3, "repeated elements become an array");
    assert_eq!(items[2]["title"], "Async <3", "CDATA is text");
    // Mixed content keeps text under #text.
    let mixed = XmlParser
        .parse(b"<p class=\"x\">hi <b>there</b></p>", &json!({}))
        .unwrap();
    assert_eq!(
        mixed,
        json!({ "p": { "@class": "x", "#text": "hi", "b": "there" } })
    );
}

#[test]
fn xml_errors_have_a_position() {
    let e = XmlParser.parse(b"<a>\n<b></a>", &json!({})).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Parse);
    assert_eq!(e.details["line"], 2);
}

#[tokio::test]
async fn parse_detects_the_format() {
    let (t, s) = ctx_parts();
    let ctx = RunCtx::new(&t, &s);
    let input = json!({ "content_type": "application/rss+xml; charset=utf-8", "body": FEED });
    let out = DataParse::new()
        .run(&json!({ "format": "auto" }), &input, &ctx)
        .await
        .unwrap();
    assert_eq!(out.output["rss"]["channel"]["item"][0]["title"], "Rust 2.0");
    let json_in = json!({ "content_type": "", "body": "{\"a\":[1,2]}" });
    let out = DataParse::new()
        .run(&json!({ "format": "auto" }), &json_in, &ctx)
        .await
        .unwrap();
    assert_eq!(out.output, json!({ "a": [1, 2] }));
}

#[tokio::test]
async fn parse_refuses_files_it_did_not_download() {
    let (t, s) = ctx_parts();
    let dir = std::env::temp_dir();
    let ctx = RunCtx::new(&t, &s).with_run("run1", Some(&dir));
    let input = json!({ "path": "/etc/passwd" });
    let e = DataParse::new()
        .run(&json!({ "format": "xml" }), &input, &ctx)
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Config);
}

#[tokio::test]
async fn parse_refuses_paths_that_climb_out_of_the_temp_folder() {
    let (t, s) = ctx_parts();
    let root = std::env::temp_dir().join(format!("ergo-sec006-{}", std::process::id()));
    let dir = root.join("tmp");
    std::fs::create_dir_all(dir.join("run1-sub")).unwrap();
    // Named like a download of this run, but one level above the temp folder.
    std::fs::write(root.join("run1-secret.xml"), "<a>secret</a>").unwrap();
    std::fs::write(dir.join("run1-sub").join("run1-nested.xml"), "<a>x</a>").unwrap();
    std::fs::write(dir.join("run1-ok.xml"), "<a>ok</a>").unwrap();
    let ctx = RunCtx::new(&t, &s).with_run("run1", Some(&dir));
    let parse = |p: std::path::PathBuf| {
        let input = json!({ "path": p.to_string_lossy() });
        let ctx = &ctx;
        async move {
            DataParse::new()
                .run(&json!({ "format": "xml" }), &input, ctx)
                .await
        }
    };

    for bad in [
        dir.join("..").join("run1-secret.xml"),
        dir.join("run1-sub")
            .join("..")
            .join("..")
            .join("run1-secret.xml"),
        dir.join("run1-sub").join("run1-nested.xml"),
        dir.join("run1-ok.xml").join(".."),
    ] {
        let e = parse(bad.clone()).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Config, "{}", bad.display());
    }
    // A file this run downloaded still parses.
    assert!(parse(dir.join("run1-ok.xml")).await.is_ok());
    std::fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn filter_keeps_matching_items_and_uses_the_empty_port() {
    let (t, s) = ctx_parts();
    let ctx = RunCtx::new(&t, &s);
    let parsed = XmlParser.parse(FEED.as_bytes(), &json!({})).unwrap();
    let cfg = json!({
        "path": "$.rss.channel.item", "mode": "rules", "match": "all",
        "rules": [{ "field": "category", "op": "equals", "value": "rust" }]
    });
    let out = DataFilter.run(&cfg, &parsed, &ctx).await.unwrap();
    assert_eq!(out.port, "out");
    assert_eq!(out.output["count"], 2);

    let expr = json!({ "path": "$.rss.channel.item", "mode": "expression", "expression": "{{ item.title == 'Gardening' }}" });
    assert_eq!(
        DataFilter.run(&expr, &parsed, &ctx).await.unwrap().output["count"],
        1
    );

    let none = json!({ "path": "$.rss.channel.item", "mode": "rules", "rules": [{ "field": "category", "op": "equals", "value": "cars" }] });
    let out = DataFilter.run(&none, &parsed, &ctx).await.unwrap();
    assert_eq!(out.port, "empty");
    assert_eq!(out.output, json!({ "items": [], "count": 0 }));
}

#[tokio::test]
async fn map_reshapes_each_item_with_paths_and_templates() {
    let (t, s) = ctx_parts();
    let ctx = RunCtx::new(&t, &s);
    let input = json!({ "items": [{ "title": "A", "link": "l1", "pubDate": "Mon" }], "count": 1 });
    let cfg = json!({ "path": "$.items", "fields": [
        { "name": "title", "value": "$.title" },
        { "name": "meta.published", "value": "$.pubDate" },
        { "name": "label", "value": "{{ item.title }} ({{ trigger.time }})" }
    ]});
    let out = DataMap.run(&cfg, &input, &ctx).await.unwrap();
    assert_eq!(
        out.output,
        json!({ "count": 1, "items": [
            { "title": "A", "meta": { "published": "Mon" }, "label": "A (2026-09-29 07:00)" }
        ]})
    );
}

#[tokio::test]
async fn compose_can_produce_json() {
    let (t, s) = ctx_parts();
    let ctx = RunCtx::new(&t, &s);
    let out = TextCompose
        .run(
            &json!({ "template": "{\"on\": true}", "format": "json" }),
            &json!({}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(out.output["json"], json!({ "on": true }));
    let bad = TextCompose
        .run(
            &json!({ "template": "{nope", "format": "json" }),
            &json!({}),
            &ctx,
        )
        .await
        .unwrap_err();
    assert_eq!(bad.kind, ErrorKind::Parse);
}

#[tokio::test]
async fn download_inline_large_and_errors() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/feed.xml"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/rss+xml")
                .set_body_string(FEED),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/big"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 1024 * 1024 + 10]))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/gone"))
        .respond_with(ResponseTemplate::new(503).set_body_string("try later"))
        .mount(&server)
        .await;

    let (t, s) = ctx_parts();
    let dir = std::env::temp_dir().join(format!("ergo-dl-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = RunCtx::new(&t, &s).with_run("run42", Some(&dir));
    let dl = HttpDownload::new();

    let out = dl.run(&json!({ "url": format!("{}/feed.xml", server.uri()), "query": [{ "key": "q", "value": "1" }] }), &json!({}), &ctx).await.unwrap();
    assert_eq!(out.output["status"], 200);
    assert_eq!(out.output["body"], FEED);
    assert!(out.output["path"].is_null());

    let big = dl
        .run(
            &json!({ "url": format!("{}/big", server.uri()) }),
            &json!({}),
            &ctx,
        )
        .await
        .unwrap();
    let file = big.output["path"].as_str().unwrap();
    assert!(
        file.contains("run42-"),
        "temp files are named after the run"
    );
    assert_eq!(std::fs::metadata(file).unwrap().len(), 1024 * 1024 + 10);
    assert_eq!(big.output["size"], 1024 * 1024 + 10);

    let e = dl
        .run(
            &json!({ "url": format!("{}/gone", server.uri()) }),
            &json!({}),
            &ctx,
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::HttpStatus);
    assert_eq!(e.details["status"], 503);
    assert_eq!(e.details["body"], "try later");

    let limit = dl
        .run(
            &json!({ "url": format!("{}/big", server.uri()), "max_mb": 1 }),
            &json!({}),
            &ctx,
        )
        .await
        .unwrap_err();
    assert!(limit.message.contains("1 MB limit"));
    assert!(ctx.take_logs().iter().any(|l| l.contains("streamed to")));
}

#[tokio::test]
async fn downloads_share_the_temp_budget() {
    let server = MockServer::start().await;
    let big = 1024 * 1024 + 10;
    Mock::given(method("GET"))
        .and(path("/big"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; big]))
        .mount(&server)
        .await;
    let url = json!({ "url": format!("{}/big", server.uri()) });

    let dir = std::env::temp_dir().join(format!("ergo-budget-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    // Room for one large download, not two.
    let space = TempSpace::new(dir.clone(), 3 << 19, 0);
    let (t, s) = ctx_parts();
    let dl = HttpDownload::new();

    let a = RunCtx::new(&t, &s)
        .with_run("runA", None)
        .with_temp_space(&space);
    let first = dl.run(&url, &json!({}), &a).await.unwrap();
    assert_eq!(first.output["size"], big);
    assert_eq!(space.used(), big as u64);

    // Another run downloading while runA's file is still there.
    let b = RunCtx::new(&t, &s)
        .with_run("runB", None)
        .with_temp_space(&space);
    let e = dl.run(&url, &json!({}), &b).await.unwrap_err();
    assert!(e.message.contains("temp space is full"), "{}", e.message);
    assert_eq!(
        space.used(),
        big as u64,
        "the failed download gives its share back"
    );
    let files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(
        files.len(),
        1,
        "the half-written file is deleted: {files:?}"
    );

    // Once runA ends (the engine deletes its files and releases it), runB fits.
    std::fs::remove_file(first.output["path"].as_str().unwrap()).unwrap();
    space.release("runA");
    assert!(dl.run(&url, &json!({}), &b).await.is_ok());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[derive(Default)]
struct Sink {
    nodes: Mutex<Vec<NodeRecord>>,
    done: Mutex<Option<(RunStatus, Option<String>)>>,
}

impl RunSink for Sink {
    fn run_started(&self, _: &RunStart) {}
    fn node_finished(&self, n: &NodeRecord) {
        self.nodes.lock().unwrap().push(n.clone());
    }
    fn run_finished(&self, _: &str, s: RunStatus, e: Option<&str>) {
        *self.done.lock().unwrap() = Some((s, e.map(str::to_string)));
    }
    fn run_skipped(&self, _: &RunStart, _: &str) {}
}

struct NoMqtt;
#[async_trait]
impl MqttPublisher for NoMqtt {
    async fn publish(&self, _: &str, _: Vec<u8>, _: u8, _: bool) -> Result<(), String> {
        Ok(())
    }
}

/// No browsers to push to.
struct NoBrowsers;

impl PushStore for NoBrowsers {
    fn subscriptions(&self) -> Result<Vec<PushSubscription>, String> {
        Ok(vec![])
    }
    fn forget(&self, _: &str) {}
}

fn no_push() -> Arc<WebPush> {
    Arc::new(WebPush::new(&WebPush::generate_key(), Arc::new(NoBrowsers)).unwrap())
}

/// Records HA action calls.
#[derive(Default)]
struct RecordingHa(Mutex<Vec<ActionCall>>);
#[async_trait]
impl HaCaller for RecordingHa {
    async fn call_action(&self, call: ActionCall) -> Result<Value, String> {
        self.0.lock().unwrap().push(call);
        Ok(json!({ "context": { "id": "c" }, "response": null }))
    }

    fn state(&self, _: &str) -> Option<Value> {
        None
    }

    fn local_now(&self) -> chrono::DateTime<chrono::FixedOffset> {
        chrono::Utc::now().fixed_offset()
    }
}

async fn run_to_end(engine: &Arc<Engine>, sink: &Sink, graph: Graph, trigger: Value) {
    engine.start(RunRequest {
        workflow_id: "wf".into(),
        version: 0,
        graph: Arc::new(graph),
        trigger_node: "t".into(),
        trigger,
    });
    for _ in 0..200 {
        if sink.done.lock().unwrap().is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the run didn't finish");
}

#[tokio::test]
async fn if_sends_the_run_down_one_branch_to_an_ha_action() {
    let graph: Graph = serde_json::from_value(json!({
        "nodes": [
            { "id": "t", "type": "trigger.manual", "config": {} },
            { "id": "if", "type": "flow.if", "config": {
                "mode": "rules", "rules": [{ "field": "to", "op": "equals", "value": "on" }] } },
            { "id": "yes", "type": "ha.action", "config": {
                "action": "light.turn_on", "entity_id": "light.hall",
                "data": "{\"brightness_pct\": {{ input.level }}}" } },
            { "id": "no", "type": "ha.action", "config": { "action": "light.turn_off", "entity_id": "light.hall" } }
        ],
        "edges": [
            { "from": "t", "to": "if" },
            { "from": "if", "fromPort": "true", "to": "yes" },
            { "from": "if", "fromPort": "false", "to": "no" }
        ]
    }))
    .unwrap();
    for (to, expected) in [("on", "turn_on"), ("off", "turn_off")] {
        let ha = Arc::new(RecordingHa::default());
        let sink = Arc::new(Sink::default());
        let engine = Engine::new(
            Arc::new(registry(None, ha.clone(), no_push())),
            sink.clone(),
            4,
            Duration::from_secs(5),
        );
        run_to_end(
            &engine,
            &sink,
            graph.clone(),
            json!({ "kind": "manual", "to": to, "level": 40 }),
        )
        .await;
        let done = sink.done.lock().unwrap().clone().unwrap();
        assert_eq!(done.0, RunStatus::Success, "{:?}", done.1);
        let calls = ha.0.lock().unwrap();
        assert_eq!(calls.len(), 1, "only one branch runs");
        assert_eq!(calls[0].service, expected);
        assert_eq!(calls[0].workflow_id, "wf");
        if to == "on" {
            assert_eq!(
                calls[0].data,
                json!({ "brightness_pct": 40 }),
                "the if passes its input on"
            );
        }
        let port = sink
            .nodes
            .lock()
            .unwrap()
            .iter()
            .find(|n| n.node_id == "if")
            .unwrap()
            .port
            .clone();
        assert_eq!(
            port.as_deref(),
            Some(if to == "on" { "true" } else { "false" })
        );
    }
}

#[test]
fn without_mqtt_its_steps_explain_why() {
    let r = registry(None, Arc::new(RecordingHa::default()), no_push());
    assert!(r.get("trigger.mqtt").is_none() && r.get("mqtt.publish").is_none());
    assert!(r.unavailable("trigger.mqtt").contains("MQTT is off"));
    let r = registry(
        Some(Arc::new(NoMqtt)),
        Arc::new(RecordingHa::default()),
        no_push(),
    );
    assert!(r.get("trigger.mqtt").is_some());
}

#[tokio::test]
async fn the_rss_pipeline_from_the_doc() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/feed.xml"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/rss+xml")
                .set_body_string(FEED),
        )
        .mount(&server)
        .await;

    let graph: Graph = serde_json::from_value(json!({
        "nodes": [
            { "id": "t", "type": "trigger.manual" },
            { "id": "dl", "type": "http.download", "config": { "url": format!("{}/feed.xml", server.uri()) } },
            { "id": "parse", "type": "data.parse", "config": { "format": "auto" } },
            { "id": "filter", "type": "data.filter", "config": { "path": "$.rss.channel.item", "mode": "rules", "match": "all",
                "rules": [{ "field": "category", "op": "equals", "value": "rust" }] } },
            { "id": "map", "type": "data.map", "config": { "path": "$.items", "fields": [
                { "name": "title", "value": "$.title" }, { "name": "link", "value": "$.link" }, { "name": "published", "value": "$.pubDate" } ] } },
            { "id": "msg", "type": "text.compose", "config": { "template": "New post: {{ input.items[0].title }} ({{ input.count }} new)" } }
        ],
        "edges": [
            { "from": "t", "to": "dl" }, { "from": "dl", "to": "parse" }, { "from": "parse", "to": "filter" },
            { "from": "filter", "to": "map" }, { "from": "map", "to": "msg" }
        ]
    })).unwrap();

    let dir = std::env::temp_dir().join(format!("ergo-pipe-{}", uuid::Uuid::new_v4()));
    let sink = Arc::new(Sink::default());
    let engine = Engine::new(
        Arc::new(registry(
            Some(Arc::new(NoMqtt)),
            Arc::new(RecordingHa::default()),
            no_push(),
        )),
        sink.clone(),
        4,
        Duration::from_secs(10),
    )
    .with_temp_space(TempSpace::new(dir, 64 << 20, 0));
    engine.start(RunRequest {
        workflow_id: "wf".into(),
        version: 0,
        graph: Arc::new(graph),
        trigger_node: "t".into(),
        trigger: json!({ "kind": "manual" }),
    });
    for _ in 0..200 {
        if sink.done.lock().unwrap().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let done = sink.done.lock().unwrap().clone().unwrap();
    assert_eq!(done.0, RunStatus::Success, "{:?}", done.1);
    let nodes = sink.nodes.lock().unwrap();
    let msg = nodes.iter().find(|n| n.node_id == "msg").unwrap();
    assert_eq!(msg.output["text"], "New post: Rust 2.0 (2 new)");
    let map = nodes.iter().find(|n| n.node_id == "map").unwrap();
    assert_eq!(
        map.output["items"][1],
        json!({ "title": "Async <3", "link": "https://e.x/3", "published": "Wed" })
    );
}

#[tokio::test]
async fn map_with_jsonata() {
    let trigger = json!({ "time": "07:00" });
    let steps = json!({ "dl": { "output": { "status": 200 } } });
    let ctx = RunCtx::new(&trigger, &steps);
    let parsed = XmlParser.parse(FEED.as_bytes(), &json!({})).unwrap();

    // A list: filtered, reshaped and wrapped as { count, items }.
    let cfg = json!({ "mode": "jsonata", "expression":
        "rss.channel.item[category = 'rust'].{ 'title': title, 'n': $count($split(title, ' ')), 'at': $trigger.time }" });
    let out = DataMap.run(&cfg, &parsed, &ctx).await.unwrap();
    assert_eq!(
        out.output,
        json!({ "count": 2, "items": [
            { "title": "Rust 2.0", "n": 2, "at": "07:00" },
            { "title": "Async <3", "n": 2, "at": "07:00" }
        ]})
    );

    // One value comes out as is; earlier steps are $steps.
    let one = json!({ "mode": "jsonata", "expression": "{ 'feed': rss.channel.title, 'http': $steps.dl.output.status }" });
    assert_eq!(
        DataMap.run(&one, &parsed, &ctx).await.unwrap().output,
        json!({ "feed": "Blog & news", "http": 200 })
    );

    // Nothing matched: an empty list rather than an error.
    let none = json!({ "mode": "jsonata", "expression": "rss.channel.item[category = 'cars']" });
    assert_eq!(
        DataMap.run(&none, &parsed, &ctx).await.unwrap().output,
        json!({ "count": 0, "items": [] })
    );

    // Errors: syntax is caught by validate, runtime problems are typed.
    assert!(
        !DataMap
            .validate(&json!({ "mode": "jsonata", "expression": "items[" }))
            .is_empty()
    );
    assert!(
        DataMap
            .validate(&json!({ "mode": "jsonata", "expression": "items.title" }))
            .is_empty()
    );
    let bad = json!({ "mode": "jsonata", "expression": "$number('abc') + 1" });
    let e = DataMap.run(&bad, &parsed, &ctx).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Template);
    assert!(e.message.starts_with("JSONata:"), "{}", e.message);
    // Runaway expressions stop at the guardrails instead of hanging a run.
    let forever =
        json!({ "mode": "jsonata", "expression": "($f := function($x){ $f($x + 1) }; $f(0))" });
    assert_eq!(
        DataMap.run(&forever, &parsed, &ctx).await.unwrap_err().kind,
        ErrorKind::Template
    );
}

#[tokio::test]
async fn filter_with_jsonata() {
    let (t, s) = ctx_parts();
    let ctx = RunCtx::new(&t, &s);
    let parsed = XmlParser.parse(FEED.as_bytes(), &json!({})).unwrap();
    let run = |expr: &str| {
        let cfg = json!({ "path": "$.rss.channel.item", "mode": "jsonata", "jsonata": expr });
        let (parsed, ctx) = (&parsed, &ctx);
        async move { DataFilter.run(&cfg, parsed, ctx).await }
    };

    let out = run("category = 'rust' and $contains($lowercase(title), 'async')")
        .await
        .unwrap();
    assert_eq!(out.output["count"], 1);
    assert_eq!(out.output["items"][0]["title"], "Async <3");

    // $input is the whole input; the channel title is outside the items.
    let out = run("$contains($input.rss.channel.title, 'news') and pubDate in ['Mon', 'Tue']")
        .await
        .unwrap();
    assert_eq!(out.output["count"], 2);

    // JSONata truthiness: a missing field is false, a non-empty string is true.
    assert_eq!(run("author").await.unwrap().port, "empty");
    assert_eq!(run("link").await.unwrap().output["count"], 3);

    assert!(
        !DataFilter
            .validate(&json!({ "mode": "jsonata", "jsonata": "title = " }))
            .is_empty()
    );
    assert!(
        DataFilter
            .validate(&json!({ "mode": "jsonata", "jsonata": "title = 'x'" }))
            .is_empty()
    );
    assert_eq!(
        run("$number(title) > 1").await.unwrap_err().kind,
        ErrorKind::Template
    );
}

#[tokio::test]
async fn request_sends_every_kind_of_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/items"))
        .and(query_param("dry", "1"))
        .and(header("authorization", "Bearer s3cret"))
        .and(header("x-source", "ergo"))
        .and(body_json(json!({ "title": "Rust \"2.0\"", "n": 2 })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "id": 7 })))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/form"))
        .and(header("content-type", "application/x-www-form-urlencoded"))
        .and(body_string("a=1&b=two+words"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/text"))
        .and(header("content-type", "text/csv"))
        .and(body_string("a,b\n1,2"))
        .respond_with(ResponseTemplate::new(200).set_body_string("fine"))
        .mount(&server)
        .await;

    let (t, s) = ctx_parts();
    let ctx = RunCtx::new(&t, &s);
    let req = HttpRequest::new();

    let out = req
        .run(
            &json!({
                "method": "POST", "url": format!("{}/items", server.uri()),
                "query": [{ "key": "dry", "value": "1" }],
                "headers": [{ "key": "X-Source", "value": "ergo" }],
                "auth": { "type": "bearer", "token": "s3cret" },
                "body_type": "json", "body": "{ \"title\": \"Rust \\\"2.0\\\"\", \"n\": 2 }"
            }),
            &json!({}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(out.output["status"], 201);
    assert_eq!(out.output["ok"], true);
    assert_eq!(
        out.output["json"],
        json!({ "id": 7 }),
        "JSON responses are parsed"
    );

    let out = req
        .run(
            &json!({ "method": "PUT", "url": format!("{}/form", server.uri()), "body_type": "form",
                "form": [{ "key": "a", "value": "1" }, { "key": "b", "value": "two words" }] }),
            &json!({}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(out.output["status"], 204);

    let out = req
        .run(
            &json!({ "method": "PATCH", "url": format!("{}/text", server.uri()), "body_type": "text",
                "body": "a,b\n1,2", "content_type": "text/csv" }),
            &json!({}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(out.output["body"], "fine");
    assert!(out.output["json"].is_null());
}

#[tokio::test]
async fn request_errors_and_status_handling() {
    let server = MockServer::start().await;
    Mock::given(path("/boom"))
        .respond_with(ResponseTemplate::new(500).set_body_string("database down"))
        .mount(&server)
        .await;
    let (t, s) = ctx_parts();
    let ctx = RunCtx::new(&t, &s);
    let req = HttpRequest::new();
    let url = format!("{}/boom", server.uri());

    let e = req
        .run(&json!({ "method": "DELETE", "url": url }), &json!({}), &ctx)
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::HttpStatus);
    assert_eq!(e.details["body"], "database down");

    // With "fail on HTTP errors" off, the response is output for later steps.
    let out = req
        .run(
            &json!({ "method": "GET", "url": url, "fail_on_status": false }),
            &json!({}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(
        (out.output["status"].clone(), out.output["ok"].clone()),
        (json!(500), json!(false))
    );

    // A template that rendered into broken JSON fails before sending.
    let e = req
        .run(
            &json!({ "method": "POST", "url": url, "body_type": "json", "body": "{ \"t\": Rust }" }),
            &json!({}),
            &ctx,
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Template);

    // Checked in the editor when the body has no template tags.
    assert!(
        !req.validate(&json!({ "url": url, "body_type": "json", "body": "{ nope" }))
            .is_empty()
    );
    assert!(
        req.validate(
            &json!({ "url": url, "body_type": "json", "body": "{ \"a\": {{ input.x }} }" })
        )
        .is_empty()
    );
    assert!(
        !req.validate(&json!({ "url": url, "method": "FETCH" }))
            .is_empty()
    );

    let refused = req
        .run(
            &json!({ "method": "GET", "url": "http://127.0.0.1:9/" }),
            &json!({}),
            &ctx,
        )
        .await
        .unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Network);
}

/// A step's token reaches the server, but run history keeps only `****`:
/// the auth token, a secret header and query value, and a JSON body key.
#[tokio::test]
async fn run_history_masks_secrets_the_server_still_gets() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/hook"))
        .and(query_param("api_key", "k-123"))
        .and(header("authorization", "Bearer t-456"))
        .and(header("x-api-key", "h-789"))
        .and(body_json(json!({ "title": "hi", "password": "p-000" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "ok": true })))
        .expect(1)
        .mount(&server)
        .await;

    let graph: Graph = serde_json::from_value(json!({
        "nodes": [
            { "id": "t", "type": "trigger.manual" },
            { "id": "req", "type": "http.request", "config": {
                "method": "POST",
                "url": format!("{}/hook?api_key=k-123", server.uri()),
                "headers": [{ "key": "X-Api-Key", "value": "h-789" }, { "key": "Accept", "value": "application/json" }],
                "auth": { "type": "bearer", "token": "t-456" },
                "body_type": "json",
                "body": "{ \"title\": \"hi\", \"password\": \"p-000\" }"
            } }
        ],
        "edges": [{ "from": "t", "to": "req" }]
    }))
    .unwrap();

    let sink = Arc::new(Sink::default());
    let engine = Engine::new(
        Arc::new(registry(
            Some(Arc::new(NoMqtt)),
            Arc::new(RecordingHa::default()),
            no_push(),
        )),
        sink.clone(),
        4,
        Duration::from_secs(10),
    );
    run_to_end(&engine, &sink, graph, json!({ "kind": "manual" })).await;
    let done = sink.done.lock().unwrap().clone().unwrap();
    assert_eq!(done.0, RunStatus::Success, "{:?}", done.1);

    let nodes = sink.nodes.lock().unwrap();
    let req = nodes.iter().find(|n| n.node_id == "req").unwrap();
    let stored = serde_json::to_string(&req.config).unwrap()
        + &serde_json::to_string(&req.output).unwrap()
        + &req.logs.join("\n");
    for secret in ["k-123", "t-456", "h-789", "p-000"] {
        assert!(!stored.contains(secret), "{secret} was stored: {stored}");
    }
    assert_eq!(req.config["auth"]["token"], ergo_core::MASK);
    assert_eq!(req.config["headers"][1]["value"], "application/json");
    assert!(
        req.config["url"]
            .as_str()
            .unwrap()
            .ends_with("/hook?api_key=****")
    );
    assert_eq!(req.output["json"]["ok"], true);
}

/// Exports blank literal secrets but keep template references, and say
/// which steps lost something.
#[test]
fn graphs_blank_literal_secrets_but_keep_templates() {
    let reg = registry(
        Some(Arc::new(NoMqtt)),
        Arc::new(RecordingHa::default()),
        no_push(),
    );
    let mut graph: Graph = serde_json::from_value(json!({
        "nodes": [
            { "id": "t", "type": "trigger.manual" },
            { "id": "a", "type": "http.download", "config": {
                "url": "https://x.io/feed", "auth": { "type": "basic", "username": "me", "password": "hunter2" } } },
            { "id": "b", "type": "http.request", "config": {
                "url": "https://x.io/{{ input.path }}",
                "auth": { "type": "bearer", "token": "{{ steps.login.output.json.token }}" } } },
            { "id": "c", "type": "text.compose", "config": { "template": "password: hunter2" } }
        ]
    }))
    .unwrap();
    let removed = reg.redact_graph(&mut graph, ergo_core::Redaction::Blank);
    assert_eq!(removed, vec!["a".to_string()]);
    assert_eq!(graph.nodes[1].config["auth"]["password"], "");
    assert_eq!(graph.nodes[1].config["auth"]["username"], "me");
    assert_eq!(
        graph.nodes[2].config["url"],
        "https://x.io/{{ input.path }}"
    );
    assert_eq!(
        graph.nodes[2].config["auth"]["token"],
        "{{ steps.login.output.json.token }}"
    );
}
