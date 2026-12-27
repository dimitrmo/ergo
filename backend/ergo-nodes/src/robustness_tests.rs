//! Hostile and broken input: whatever a feed, a broker or a config field
//! holds, a step answers with an error, and never takes the process down.
//!
//! Everything here runs on a thread with the stack a tokio worker has, so
//! runaway recursion shows up the way it would in the add-on.

use ergo_core::{ErrorKind, NodeError, NodeExecutor, Redaction, RunCtx};
use serde_json::{Value, json};

use crate::jsonata;
use crate::*;

const WORKER_STACK: usize = 2 * 1024 * 1024;

fn on_a_worker_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(WORKER_STACK)
        .spawn(f)
        .unwrap()
        .join()
        .expect("no panic")
}

fn eval(expr: &str, input: Value) -> Result<Option<Value>, NodeError> {
    let expr = expr.to_string();
    on_a_worker_stack(move || {
        let (t, s) = (json!({}), json!({}));
        jsonata::eval(&expr, &input, &RunCtx::new(&t, &s))
    })
}

#[test]
fn deeply_nested_xml_is_an_error_not_a_crash() {
    let e = on_a_worker_stack(|| {
        let depth = 200_000;
        let xml = "<a>".repeat(depth) + &"</a>".repeat(depth);
        let r = XmlParser.parse(xml.as_bytes(), &json!({}));
        // What a run does with a result: size it up, copy it, drop it.
        r.map(|v| v.clone().to_string().len())
    })
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Parse);
    assert!(e.message.contains("nested"), "{}", e.message);
}

#[test]
fn deeply_nested_json_is_an_error_not_a_crash() {
    let e = on_a_worker_stack(|| {
        let json = "[".repeat(200_000);
        JsonParser.parse(json.as_bytes(), &json!({})).map(drop)
    })
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Parse);
}

#[test]
fn runaway_jsonata_recursion_stops_with_an_error() {
    let e = eval("($f := function($x){ 1 + $f($x + 1) }; $f(0))", json!({})).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Template);
}

#[test]
fn endless_jsonata_loops_stop_with_an_error() {
    let started = std::time::Instant::now();
    // Tail calls don't grow the stack, so only the clock can stop this one.
    let e = eval("($f := function($x){ $f($x + 1) }; $f(0))", json!({})).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Template);
    assert!(started.elapsed().as_secs() < 10);
}

#[test]
fn huge_jsonata_sequences_stop_with_an_error() {
    let e = eval("[1..9999999]", json!({})).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Template);
}

#[test]
fn deeply_nested_jsonata_source_is_an_error_not_a_crash() {
    let r = on_a_worker_stack(|| jsonata::check(&("(".repeat(50_000) + "1" + &")".repeat(50_000))));
    assert!(r.is_err());
}

#[test]
fn a_catastrophic_regex_does_not_hang_a_run() {
    let started = std::time::Instant::now();
    let _ = eval(
        "$match(text, /(a+)+$/)",
        json!({ "text": format!("{}!", "a".repeat(40)) }),
    );
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
}

struct NoHa;

#[async_trait::async_trait]
impl HaCaller for NoHa {
    async fn call_action(&self, _: ActionCall) -> Result<Value, String> {
        Err("no HA here".into())
    }
    fn state(&self, _: &str) -> Option<Value> {
        None
    }
    fn local_now(&self) -> chrono::DateTime<chrono::FixedOffset> {
        chrono::Utc::now().fixed_offset()
    }
}

struct NoMqtt;

#[async_trait::async_trait]
impl MqttPublisher for NoMqtt {
    async fn publish(&self, _: &str, _: Vec<u8>, _: u8, _: bool) -> Result<(), String> {
        Err("no broker here".into())
    }
}

struct NoBrowsers;

impl PushStore for NoBrowsers {
    fn subscriptions(&self) -> Result<Vec<PushSubscription>, String> {
        Err("the list can't be read".into())
    }
    fn forget(&self, _: &str) {}
}

fn everything() -> ergo_core::Registry {
    let push = WebPush::new(&WebPush::generate_key(), std::sync::Arc::new(NoBrowsers)).unwrap();
    registry(
        Some(std::sync::Arc::new(NoMqtt)),
        std::sync::Arc::new(NoHa),
        std::sync::Arc::new(push),
    )
}

/// A draft is saved as it is, and an import can hold anything, so every
/// setting of every step may be any JSON at all. Checking such a step, hiding
/// its secrets and running it may fail, but only with an error.
#[tokio::test]
async fn no_setting_of_any_step_can_crash_it() {
    let odd = [
        json!(null),
        json!(true),
        json!(-1),
        json!(1e300),
        json!(u64::MAX),
        json!(""),
        json!(" "),
        json!("1e300"),
        json!("-0"),
        json!("NaN"),
        json!("inf"),
        json!("\u{0}\u{feff}\u{202e}é💡"),
        json!("{{"),
        json!("{% for %}"),
        json!("$[?(@"),
        json!("$..*"),
        json!("http://"),
        json!("http://user:pw@[::1]:0/?key=x#y"),
        json!("99:99"),
        json!("* * * * *"),
        json!([]),
        json!([null, 1, "x", {}, []]),
        json!([{ "key": "a\nb", "value": "c\r\nd", "field": "$[", "op": "?", "name": "a..b" }]),
        json!({}),
        json!({ "type": "header", "header": "a b", "value": "\n" }),
    ];
    // The settings that choose how a step works, each with its real values.
    let modes = [
        json!({}),
        json!({ "mode": "jsonata" }),
        json!({ "mode": "expression" }),
        json!({ "mode": "rules" }),
        json!({ "output": "json" }),
        json!({ "unit": "hours", "body_type": "json", "format": "json" }),
        json!({ "unit": "seconds", "body_type": "text", "format": "xml" }),
        json!({ "body_type": "form", "method": "POST" }),
    ];
    let registry = everything();
    let input = json!({ "items": [{ "a": 1 }, null, "x"], "text": "é" });
    let (t, s) = (json!({}), json!({}));
    for schema in registry.schemas() {
        let step = registry.get(schema.node_type).unwrap();
        for value in &odd {
            for mode in &modes {
                let mut cfg = mode.clone();
                for field in &schema.fields {
                    if mode.get(field.key).is_none() {
                        cfg[field.key] = value.clone();
                    }
                }
                step.validate(&cfg);
                step.time_limit(&cfg);
                for how in [Redaction::Mask, Redaction::Blank] {
                    step.redact(&mut cfg.clone(), how);
                }
                let ctx = RunCtx::new(&t, &s);
                // Long enough for all but a real pause or a real request.
                let run = step.run(&cfg, &input, &ctx);
                let _ = tokio::time::timeout(std::time::Duration::from_millis(2), run).await;
            }
        }
    }
}

#[test]
fn a_pause_of_any_length_is_checked_not_multiplied_out() {
    for unit in ["seconds", "minutes", "hours"] {
        for amount in [
            json!(1e300),
            json!("1e300"),
            json!(f64::MAX),
            json!(u64::MAX),
        ] {
            let cfg = json!({ "amount": amount, "unit": unit });
            assert_eq!(
                flow::FlowDelay.validate(&cfg),
                ["A pause can be at most 24 hours"],
                "{cfg}"
            );
        }
    }
}

#[test]
fn templates_that_never_end_or_never_parse_are_errors() {
    let render = |text: &str| {
        let text = text.to_string();
        on_a_worker_stack(move || {
            let (t, s) = (json!({}), json!({}));
            RunCtx::new(&t, &s).render(&text, &json!({ "n": 1 }), json!({}))
        })
    };
    for bad in [
        "{% for a in range(9999999) %}{% for b in range(9999999) %}x{% endfor %}{% endfor %}",
        "{% macro m() %}{{ m() }}{% endmacro %}{{ m() }}",
        "{{ input.n",
        "{{ input.n | nope }}",
        "{% include 'x' %}",
    ] {
        assert_eq!(render(bad).unwrap_err().kind, ErrorKind::Template, "{bad}");
    }
    let nested = "{{ ".to_string() + &"(".repeat(50_000) + "1" + &")".repeat(50_000) + " }}";
    assert!(render(&nested).is_err());
}

#[test]
fn garbled_xml_is_an_error_not_a_crash() {
    for bad in [
        &b""[..],
        b"   ",
        b"plain text",
        b"<",
        b"<a",
        b"<a b=></a>",
        b"<a></b>",
        b"</a>",
        b"<a>&nope;</a>",
        b"<a/><b/>",
        b"<a><![CDATA[</a>",
        b"\xff\xfe<\x00a\x00/\x00>\x00",
        b"<a>\xff\xff</a>",
        b"<!DOCTYPE a [<!ENTITY x \"&x;&x;\">]><a>&x;</a>",
        b"<!DOCTYPE a [<!ENTITY x SYSTEM \"file:///etc/passwd\">]><a>&x;</a>",
    ] {
        // Some parsers would let a few of these pass; none may read a file.
        if let Ok(v) = XmlParser.parse(bad, &json!({})) {
            assert!(!v.to_string().contains("root:"), "{v}");
        }
    }
    // As deep as allowed is fine, and its JSON can be read back.
    let xml = "<a>".repeat(100) + &"</a>".repeat(100);
    let v = XmlParser.parse(xml.as_bytes(), &json!({})).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&v.to_string()).unwrap(), v);
}

async fn step(step: &dyn NodeExecutor, cfg: Value, input: Value) -> Result<Value, NodeError> {
    let (t, s) = (json!({}), json!({}));
    let ctx = RunCtx::new(&t, &s);
    step.run(&cfg, &input, &ctx).await.map(|o| o.output)
}

#[tokio::test]
async fn servers_that_misbehave_are_errors_that_say_so() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (dl, rq) = (HttpDownload::default(), HttpRequest::default());
    /// Answers every request with `answer`, then closes, or hangs.
    async fn server(answer: &'static str, hang: bool) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", l.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                tokio::spawn(async move {
                    let _ = s.read(&mut [0u8; 4096]).await;
                    let _ = s.write_all(answer.as_bytes()).await;
                    if hang {
                        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    }
                });
            }
        });
        url
    }
    let cut = server("HTTP/1.1 200 OK\r\ncontent-length: 999\r\n\r\nhalf", false).await;
    let stuck = server("HTTP/1.1 200 OK\r\ncontent-length: 999\r\n\r\nhalf", true).await;
    let silent = server("", true).await;
    let garbage = server("\u{1}\u{2} what?\r\n\r\n", false).await;
    let not_json = server("HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\n<html", false).await;
    for (url, kind, says) in [
        (&cut, ErrorKind::Network, "interrupted"),
        (&stuck, ErrorKind::Timeout, "interrupted"),
        (&silent, ErrorKind::Timeout, ""),
        (&garbage, ErrorKind::Network, ""),
    ] {
        let cfg = json!({ "url": url, "timeout_s": 1 });
        for node in [&dl as &dyn NodeExecutor, &rq] {
            let e = step(node, cfg.clone(), json!({})).await.unwrap_err();
            assert_eq!(e.kind, kind, "{}", e.message);
            assert!(e.message.contains(says), "{}", e.message);
        }
    }
    let cfg = json!({ "url": not_json, "response": "json" });
    let e = step(&rq, cfg, json!({})).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Parse);
    assert_eq!(e.details["body"], "<html");
    for url in ["file:///etc/passwd", "ftp://x", "nope", ""] {
        let e = step(&dl, json!({ "url": url }), json!({})).await;
        assert_eq!(e.unwrap_err().kind, ErrorKind::Config, "{url:?}");
    }
}

#[tokio::test]
async fn every_way_to_log_in_is_sent_and_redirects_can_be_refused() {
    use wiremock::matchers::{header, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let server = MockServer::start().await;
    for (at, name, value) in [
        ("/basic", "authorization", "Basic dTpw"),
        ("/header", "x-key", "k"),
    ] {
        Mock::given(path(at))
            .and(header(name, value))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
    }
    Mock::given(path("/moved"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", "/basic"))
        .mount(&server)
        .await;
    let rq = HttpRequest::new();
    let get = |at: &str, auth: Value| {
        let url = format!("{}{at}", server.uri());
        step(
            &rq,
            json!({ "url": url, "auth": auth, "follow_redirects": false }),
            json!({}),
        )
    };
    let basic = json!({ "type": "basic", "username": "u", "password": "p" });
    get("/basic", basic).await.unwrap();
    let key = json!({ "type": "header", "header": " x-key ", "value": "k" });
    get("/header", key).await.unwrap();
    let e = get("/moved", json!({})).await.unwrap_err();
    assert_eq!(e.details["status"], 302);
}

#[tokio::test]
async fn every_rule_a_filter_offers() {
    let items = json!([
        { "n": 1, "name": "Ann", "tags": ["a", "B"], "gone": null },
        { "n": "20", "name": "bob", "tags": [], "on": true },
    ]);
    for (field, op, value, kept) in [
        ("n", "equals", "1.0", 1),
        ("name", "equals", "BOB", 1),
        ("n", "not_equals", "1", 1),
        ("name", "contains", "N", 1),
        ("tags", "contains", "b", 1),
        ("tags", "not_contains", "b", 1),
        ("name", "starts_with", "a", 1),
        ("name", "ends_with", "OB", 1),
        ("n", "greater_than", "0", 2),
        ("n", "less_than", "5", 1),
        ("name", "less_than", "5", 0),
        ("on", "exists", "", 1),
        ("gone", "not_exists", "", 2),
        ("on", "equals", "true", 1),
        ("$.tags[*]", "contains", "a", 1),
        ("name", "no_such_rule", "x", 0),
    ] {
        let cfg = json!({ "path": "$", "rules": [{ "field": field, "op": op, "value": value }] });
        let out = step(&DataFilter, cfg, items.clone()).await.unwrap();
        assert_eq!(out["count"], kept, "{field} {op} {value:?}");
    }
    // Any rule, instead of all of them.
    let cfg = json!({ "path": "$", "match": "any", "rules": [
        { "field": "n", "op": "equals", "value": "1" },
        { "field": "name", "op": "equals", "value": "bob" } ] });
    assert_eq!(step(&DataFilter, cfg, items).await.unwrap()["count"], 2);
    // Nothing there, or null: no items, rather than an error.
    for (path, input) in [("$.nope", json!({})), ("$.x", json!({ "x": null }))] {
        let cfg = json!({ "path": path, "mode": "expression", "expression": "yes" });
        assert_eq!(step(&DataFilter, cfg, input).await.unwrap()["count"], 0);
    }
}

#[tokio::test]
async fn parse_tells_formats_apart_or_asks() {
    let parse = DataParse::default();
    let of = |body: &str, ct: &str| {
        step(
            &parse,
            json!({}),
            json!({ "body": body, "content_type": ct }),
        )
    };
    assert_eq!(of("{\"a\":1}", "").await.unwrap()["a"], 1);
    assert_eq!(of("  <a>x</a>", "").await.unwrap()["a"], "x");
    assert_eq!(
        of("<a>x</a>", "application/atom+xml").await.unwrap()["a"],
        "x"
    );
    assert_eq!(of("[1]", "application/ld+json").await.unwrap(), json!([1]));
    let e = of("hello", "text/plain").await.unwrap_err();
    assert!(e.message.contains("pick one"), "{}", e.message);
    let e = step(
        &parse,
        json!({ "format": "yaml" }),
        json!({ "body": "a: 1" }),
    )
    .await;
    assert_eq!(e.unwrap_err().kind, ErrorKind::Config);
}

/// What Home Assistant or a broker answers ends up in the run, word for word.
#[tokio::test]
async fn refusals_from_other_systems_fail_the_step_with_their_words() {
    let ha = || std::sync::Arc::new(NoHa);
    let cfg = json!({ "action": "light.turn_on", "entity_id": ["light.a"], "data": { "a": 1 } });
    let e = step(&HaAction::new(ha()), cfg, json!({}))
        .await
        .unwrap_err();
    assert_eq!((e.kind, e.message.as_str()), (ErrorKind::Ha, "no HA here"));
    assert_eq!(e.details["data"], json!({ "a": 1 }));
    assert_eq!(e.to_string(), "no HA here");
    let cfg = json!({ "action": "light.turn_on", "data": 7 });
    let e = step(&HaAction::new(ha()), cfg, json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Config);
    let cfg = json!({ "service": "notify.x", "message": 7 });
    let e = step(&HaNotify::new(ha()), cfg, json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.message, "no HA here");
    let sun = json!({ "rules": [{ "kind": "sun" }] });
    let e = step(&FlowIf::new(ha()), sun, json!({})).await.unwrap_err();
    assert!(e.message.contains("sun.sun"));
}

/// The status is what matters, not that the error page is a large one.
#[tokio::test]
async fn a_huge_error_page_still_reports_the_status() {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};
    let server = MockServer::start().await;
    let page = vec![b'x'; 3 * 1024 * 1024];
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500).set_body_bytes(page))
        .mount(&server)
        .await;
    let cfg = json!({ "url": server.uri(), "max_mb": 1 });
    let e = step(&HttpDownload::new(), cfg, json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::HttpStatus, "{}", e.message);
    assert_eq!(e.details["body"].as_str().unwrap().len(), 2048);
}
