//! Engine and validation tests with fake nodes.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::engine::{MAX_STORED_BYTES, cap_for_storage};
use crate::*;

struct FakeTrigger;

#[async_trait]
impl NodeExecutor for FakeTrigger {
    fn schema(&self) -> NodeSchema {
        NodeSchema::new("test.trigger", NodeKind::Trigger, "Trigger")
    }
    async fn run(&self, _: &Value, input: &Value, _: &RunCtx<'_>) -> Result<NodeOutput, NodeError> {
        Ok(NodeOutput::out(input.clone()))
    }
}

/// Outputs `{ msg }` from its rendered config; fails with a typed error when
/// `msg` is "boom"; waits `sleep_ms`; logs what it did.
struct Echo;

#[async_trait]
impl NodeExecutor for Echo {
    fn schema(&self) -> NodeSchema {
        NodeSchema::new("test.echo", NodeKind::Action, "Echo")
            .field(Field::new("msg", "Message", FieldType::Template).required())
    }
    async fn run(&self, cfg: &Value, _: &Value, ctx: &RunCtx<'_>) -> Result<NodeOutput, NodeError> {
        if let Some(ms) = cfg["sleep_ms"].as_u64() {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
        match cfg["msg"].as_str() {
            Some("boom") => {
                Err(NodeError::new(ErrorKind::Mqtt, "boom").details(json!({ "code": 7 })))
            }
            msg => {
                ctx.log(format!("echoed {msg:?}"));
                Ok(NodeOutput::out(json!({ "msg": msg })))
            }
        }
    }
}

#[derive(Default)]
struct Recorder {
    nodes: Mutex<Vec<NodeRecord>>,
    finished: Mutex<Vec<(RunStatus, Option<String>)>>,
    skipped: Mutex<Vec<String>>,
}

impl RunSink for Recorder {
    fn run_started(&self, _: &RunStart) {}
    fn node_finished(&self, node: &NodeRecord) {
        self.nodes.lock().unwrap().push(node.clone());
    }
    fn run_finished(&self, _: &str, status: RunStatus, error: Option<&str>) {
        self.finished
            .lock()
            .unwrap()
            .push((status, error.map(str::to_string)));
    }
    fn run_skipped(&self, _: &RunStart, reason: &str) {
        self.skipped.lock().unwrap().push(reason.to_string());
    }
}

fn registry() -> Arc<Registry> {
    let mut r = Registry::default();
    r.register(FakeTrigger);
    r.register(Echo);
    Arc::new(r)
}

fn graph(json: Value) -> Graph {
    serde_json::from_value(json).unwrap()
}

/// trigger -> a -> b, where a reads its input and b reads a's output two ways.
fn chain() -> Graph {
    graph(json!({
        "nodes": [
            { "id": "t", "type": "test.trigger" },
            { "id": "a", "type": "test.echo", "config": { "msg": "to={{ input.to }}" } },
            { "id": "b", "type": "test.echo", "config": { "msg": "{{ input.msg }} / {{ steps.a.output.msg }} / {{ trigger.to }}" } }
        ],
        "edges": [ { "from": "t", "to": "a" }, { "from": "a", "to": "b" } ]
    }))
}

async fn run(g: Graph, sink: Arc<Recorder>) -> StartOutcome {
    let engine = Engine::new(registry(), sink.clone(), 4, Duration::from_secs(1));
    let outcome = engine.start(RunRequest {
        workflow_id: "wf".into(),
        version: 1,
        graph: Arc::new(g),
        trigger_node: "t".into(),
        trigger: json!({ "to": "on" }),
    });
    for _ in 0..100 {
        if !sink.finished.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    outcome
}

#[tokio::test]
async fn each_step_gets_the_previous_output_as_input() {
    let sink = Arc::new(Recorder::default());
    run(chain(), sink.clone()).await;
    let nodes = sink.nodes.lock().unwrap();
    assert_eq!(nodes.len(), 3);
    // The trigger's output is the event; the first step gets it as input.
    assert_eq!(nodes[1].input, json!({ "to": "on" }));
    assert_eq!(nodes[1].config, json!({ "msg": "to=on" }));
    assert_eq!(nodes[1].output, json!({ "msg": "to=on" }));
    // The second step sees its input, an earlier step's output, and the trigger.
    assert_eq!(nodes[2].input, json!({ "msg": "to=on" }));
    assert_eq!(nodes[2].output, json!({ "msg": "to=on / to=on / on" }));
    assert_eq!(
        nodes[2].logs,
        vec![r#"echoed Some("to=on / to=on / on")"#.to_string()]
    );
    assert_eq!(nodes[2].attempts.len(), 1);
    assert_eq!(sink.finished.lock().unwrap()[0].0, RunStatus::Success);
}

#[tokio::test]
async fn a_step_reached_by_two_branches_runs_once_per_branch() {
    // t -> a, t -> b, a -> m, b -> m
    let g = graph(json!({
        "nodes": [
            { "id": "t", "type": "test.trigger" },
            { "id": "a", "type": "test.echo", "config": { "msg": "from a" } },
            { "id": "b", "type": "test.echo", "config": { "msg": "from b" } },
            { "id": "m", "type": "test.echo", "config": { "msg": "m got {{ input.msg }}" } }
        ],
        "edges": [
            { "from": "t", "to": "a" }, { "from": "t", "to": "b" },
            { "from": "a", "to": "m" }, { "from": "b", "to": "m" }
        ]
    }));
    let sink = Arc::new(Recorder::default());
    run(g, sink.clone()).await;
    let nodes = sink.nodes.lock().unwrap();
    let m: Vec<_> = nodes
        .iter()
        .filter(|n| n.node_id == "m")
        .map(|n| n.output["msg"].clone())
        .collect();
    assert_eq!(m, vec![json!("m got from a"), json!("m got from b")]);
}

#[tokio::test]
async fn steps_only_see_their_own_path() {
    // b runs on a different branch than a, so `steps.a` doesn't exist there:
    // reading from a step that didn't run on this path is a template error.
    let g = graph(json!({
        "nodes": [
            { "id": "t", "type": "test.trigger" },
            { "id": "a", "type": "test.echo", "config": { "msg": "a" } },
            { "id": "b", "type": "test.echo", "config": { "msg": "[{{ steps.a.output.msg }}]" } }
        ],
        "edges": [ { "from": "t", "to": "a" }, { "from": "t", "to": "b" } ]
    }));
    let sink = Arc::new(Recorder::default());
    run(g, sink.clone()).await;
    let nodes = sink.nodes.lock().unwrap();
    let b = nodes.iter().find(|n| n.node_id == "b").unwrap();
    assert_eq!(b.error.as_ref().unwrap().kind, ErrorKind::Template);
}

#[tokio::test]
async fn a_failing_step_records_a_typed_error_and_stops_the_run() {
    let mut g = chain();
    g.nodes[1].config = json!({ "msg": "boom" });
    let sink = Arc::new(Recorder::default());
    run(g, sink.clone()).await;
    let nodes = sink.nodes.lock().unwrap();
    assert_eq!(nodes.len(), 2);
    let err = nodes[1].error.as_ref().unwrap();
    assert_eq!(err.kind, ErrorKind::Mqtt);
    assert_eq!(err.details, json!({ "code": 7 }));
    assert!(nodes[1].port.is_none());
    let finished = sink.finished.lock().unwrap();
    assert_eq!(finished[0].0, RunStatus::Failed);
    assert_eq!(finished[0].1.as_deref(), Some("a test.echo: boom"));
}

#[tokio::test]
async fn slow_steps_time_out_with_a_timeout_error() {
    let mut g = chain();
    g.nodes[1].config = json!({ "msg": "x", "sleep_ms": 5000 });
    let sink = Arc::new(Recorder::default());
    run(g, sink.clone()).await;
    let nodes = sink.nodes.lock().unwrap();
    assert_eq!(nodes[1].error.as_ref().unwrap().kind, ErrorKind::Timeout);
}

#[tokio::test]
async fn template_errors_are_typed() {
    let mut g = chain();
    g.nodes[1].config = json!({ "msg": "{{ nope.x }}" });
    let sink = Arc::new(Recorder::default());
    run(g, sink.clone()).await;
    let nodes = sink.nodes.lock().unwrap();
    assert_eq!(nodes[1].error.as_ref().unwrap().kind, ErrorKind::Template);
}

#[tokio::test]
async fn single_mode_skips_overlapping_runs() {
    let mut g = chain();
    g.nodes[1].config = json!({ "msg": "x", "sleep_ms": 200 });
    let g = Arc::new(g);
    let sink = Arc::new(Recorder::default());
    let engine = Engine::new(registry(), sink.clone(), 4, Duration::from_secs(1));
    let req = || RunRequest {
        workflow_id: "wf".into(),
        version: 1,
        graph: g.clone(),
        trigger_node: "t".into(),
        trigger: json!({}),
    };
    assert!(matches!(engine.start(req()), StartOutcome::Started { .. }));
    assert!(matches!(engine.start(req()), StartOutcome::Skipped { .. }));
    assert_eq!(sink.skipped.lock().unwrap()[0], "already running");
}

#[test]
fn large_values_are_capped_for_storage() {
    let small = json!({ "a": 1 });
    assert_eq!(cap_for_storage(small.clone()), small);
    let big = json!({ "text": "x".repeat(MAX_STORED_BYTES + 10) });
    let capped = cap_for_storage(big.clone());
    assert_eq!(capped["truncated"], json!(true));
    assert_eq!(capped["size"], json!(big.to_string().len()));
    assert_eq!(capped["preview"].as_str().unwrap().len(), MAX_STORED_BYTES);
}

#[test]
fn validation_catches_structural_problems() {
    let g = graph(json!({
        "nodes": [
            { "id": "t", "type": "test.trigger" },
            { "id": "a", "type": "test.echo", "config": {} },
            { "id": "b", "type": "test.echo", "config": { "msg": "x" } },
            { "id": "c", "type": "nope" }
        ],
        "edges": [
            { "from": "t", "to": "a" },
            { "from": "a", "to": "b" },
            { "from": "b", "to": "a" },
            { "from": "a", "to": "t" }
        ]
    }));
    let issues = validate(&g, &registry());
    let text: Vec<String> = issues.iter().map(|i| i.message.clone()).collect();
    assert!(text.iter().any(|m| m == "Message is required"), "{text:?}");
    assert!(
        text.iter().any(|m| m.contains("unknown node type")),
        "{text:?}"
    );
    assert!(text.iter().any(|m| m.contains("loop")), "{text:?}");
    assert!(text.iter().any(|m| m.contains("incoming")), "{text:?}");
    assert!(has_errors(&issues));
}

#[test]
fn disabled_node_types_explain_themselves() {
    let mut r = (*registry()).clone();
    r.disable("test.echo", "echo is turned off");
    let g = graph(json!({
        "nodes": [
            { "id": "t", "type": "test.trigger", "config": {} },
            { "id": "a", "type": "test.echo", "config": { "message": "hi" } }
        ],
        "edges": [{ "from": "t", "to": "a" }]
    }));
    let issues = validate(&g, &r);
    assert!(r.get("test.echo").is_none());
    assert!(
        issues.iter().any(|i| i.message == "echo is turned off"),
        "{issues:?}"
    );
}

#[test]
fn a_valid_chain_has_no_errors() {
    assert!(!has_errors(&validate(&chain(), &registry())));
}

#[test]
fn unfinished_steps_block_going_live_but_not_a_test_run() {
    let mut g = chain();
    g.nodes[2].config = json!({});
    let issues = validate(&g, &registry());
    assert!(has_errors(&issues));
    assert!(!blocks_test_run(&issues));

    let mut broken = g.clone();
    broken
        .edges
        .push(serde_json::from_value(json!({ "from": "b", "to": "a" })).unwrap());
    assert!(blocks_test_run(&validate(&broken, &registry())));
}

#[tokio::test]
async fn an_unfinished_step_fails_without_running() {
    let mut g = chain();
    g.nodes[2].config = json!({});
    let sink = Arc::new(Recorder::default());
    run(g, sink.clone()).await;
    let nodes = sink.nodes.lock().unwrap();
    assert!(
        nodes[1].error.is_none(),
        "the finished step before it still runs"
    );
    let err = nodes[2].error.as_ref().unwrap();
    assert_eq!(err.kind, ErrorKind::Config);
    assert_eq!(err.message, "this step isn't finished: Message is required");
    assert!(nodes[2].logs.is_empty(), "it never ran");
}

/// Panics when it runs, like a bug in a step or a library it uses.
struct Crash;

#[async_trait]
impl NodeExecutor for Crash {
    fn schema(&self) -> NodeSchema {
        NodeSchema::new("test.crash", NodeKind::Action, "Crash")
    }
    async fn run(&self, _: &Value, _: &Value, _: &RunCtx<'_>) -> Result<NodeOutput, NodeError> {
        panic!("a bug in a step")
    }
}

async fn wait_for_runs(sink: &Recorder, n: usize) {
    for _ in 0..300 {
        if sink.finished.lock().unwrap().len() >= n {
            // The workflow is free again a moment after its run is recorded.
            tokio::time::sleep(Duration::from_millis(20)).await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the run never finished");
}

#[tokio::test]
async fn a_step_that_panics_fails_its_run_and_the_workflow_can_run_again() {
    let mut r = (*registry()).clone();
    r.register(Crash);
    let g = Arc::new(graph(json!({
        "nodes": [ { "id": "t", "type": "test.trigger" }, { "id": "x", "type": "test.crash" } ],
        "edges": [ { "from": "t", "to": "x" } ]
    })));
    let sink = Arc::new(Recorder::default());
    // One slot, so a crash that kept it would block the second run too.
    let engine = Engine::new(Arc::new(r), sink.clone(), 1, Duration::from_secs(1));
    let start = || {
        engine.start(RunRequest {
            workflow_id: "wf".into(),
            version: 1,
            graph: g.clone(),
            trigger_node: "t".into(),
            trigger: json!({}),
        })
    };
    for n in 1..=2 {
        assert!(matches!(start(), StartOutcome::Started { .. }), "run {n}");
        wait_for_runs(&sink, n).await;
    }
    for (status, error) in sink.finished.lock().unwrap().iter() {
        assert_eq!(*status, RunStatus::Failed);
        assert!(error.as_deref().unwrap().contains("crashed"), "{error:?}");
    }
}

fn request(g: Graph, version: i64) -> RunRequest {
    RunRequest {
        workflow_id: "wf".into(),
        version,
        graph: Arc::new(g),
        trigger_node: "t".into(),
        trigger: json!({}),
    }
}

/// Runs `g` to its end and gives how it ended.
async fn ending(g: Graph) -> (RunStatus, String) {
    let sink = Arc::new(Recorder::default());
    let engine = Engine::new(registry(), sink.clone(), 4, Duration::from_secs(5));
    engine.start(request(g, 1));
    wait_for_runs(&sink, 1).await;
    let (status, error) = sink.finished.lock().unwrap()[0].clone();
    (status, error.unwrap_or_default())
}

/// Every step leads to the next one twice, so the work doubles at each: ten
/// small steps are a thousand runs of the last one, and forty would never end.
#[tokio::test]
async fn a_run_that_keeps_branching_is_stopped() {
    let mut nodes = vec![json!({ "id": "t", "type": "test.trigger" })];
    let mut edges = vec![];
    let mut last = "t".to_string();
    for i in 0..40 {
        let id = format!("n{i}");
        nodes.push(json!({ "id": id, "type": "test.echo", "config": { "msg": "x" } }));
        edges.push(json!({ "from": last, "to": id }));
        edges.push(json!({ "from": last, "to": id }));
        last = id;
    }
    let (status, error) = ending(graph(json!({ "nodes": nodes, "edges": edges }))).await;
    assert_eq!(status, RunStatus::Failed);
    assert!(error.contains("stopped after"), "{error}");
}

#[tokio::test]
async fn a_graph_with_holes_fails_its_run() {
    let missing = json!({ "nodes": [{ "id": "t", "type": "test.trigger" }],
                          "edges": [{ "from": "t", "to": "gone" }] });
    let (status, error) = ending(graph(missing)).await;
    assert_eq!(
        (status, error.as_str()),
        (RunStatus::Failed, "missing node gone")
    );
    let unknown = json!({ "nodes": [{ "id": "t", "type": "test.nope" }] });
    let (status, error) = ending(graph(unknown)).await;
    assert_eq!(status, RunStatus::Failed);
    assert!(error.contains("test.nope"), "{error}");
}

#[tokio::test]
async fn runs_beyond_the_limit_are_skipped_and_leave_their_workflow_free() {
    let sink = Arc::new(Recorder::default());
    let engine = Engine::new(registry(), sink.clone(), 1, Duration::from_secs(5));
    let slow = graph(json!({
        "nodes": [{ "id": "t", "type": "test.trigger" },
                  { "id": "a", "type": "test.echo", "config": { "msg": "x", "sleep_ms": 100 } }],
        "edges": [{ "from": "t", "to": "a" }]
    }));
    engine.start(request(slow, 1));
    // Another workflow (a draft counts as one) finds every slot taken.
    let outcome = engine.start(request(chain(), 0));
    assert!(
        matches!(outcome, StartOutcome::Skipped { ref reason, .. } if reason.contains("too many")),
        "{outcome:?}"
    );
    assert_eq!(sink.skipped.lock().unwrap().len(), 1);
    wait_for_runs(&sink, 1).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(matches!(
        engine.start(request(chain(), 0)),
        StartOutcome::Started { .. }
    ));
}

#[tokio::test]
async fn temp_files_go_when_ergo_starts_and_when_their_run_ends() {
    /// Leaves a file behind, like a large download does.
    struct Leaves;
    #[async_trait]
    impl NodeExecutor for Leaves {
        fn schema(&self) -> NodeSchema {
            NodeSchema::new("test.leaves", NodeKind::Trigger, "Leaves")
        }
        async fn run(
            &self,
            _: &Value,
            _: &Value,
            ctx: &RunCtx<'_>,
        ) -> Result<NodeOutput, NodeError> {
            let name = format!("{}-x.download", ctx.run_id);
            std::fs::write(ctx.temp_dir.unwrap().join(name), "x").unwrap();
            ctx.temp_space.unwrap().reserve(ctx.run_id, 1).unwrap();
            Ok(NodeOutput::out(json!({})))
        }
    }
    let dir = std::env::temp_dir().join(format!("ergo-engine-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("stale.download"), "x").unwrap();
    let mut r = Registry::default();
    r.register(Leaves);
    let sink = Arc::new(Recorder::default());
    let engine = Engine::new(Arc::new(r), sink.clone(), 1, Duration::from_secs(5))
        .with_temp_space(TempSpace::new(dir.clone(), 10, 0));
    assert!(!dir.join("stale.download").exists());
    std::fs::write(dir.join("someone-elses"), "x").unwrap();
    let g = graph(json!({ "nodes": [{ "id": "t", "type": "test.leaves" }] }));
    engine.start(request(g, 1));
    wait_for_runs(&sink, 1).await;
    assert_eq!(sink.finished.lock().unwrap()[0].0, RunStatus::Success);
    let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
    assert_eq!(left.len(), 1, "only the other file: {left:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn text_is_cut_between_characters() {
    let v = cap_for_storage(json!("é💡".repeat(MAX_STORED_BYTES)));
    assert!(v.to_string().len() < MAX_STORED_BYTES * 3);
}

#[test]
fn shapes_no_editor_draws_are_reported() {
    let bad = graph(json!({
        "nodes": [
            { "id": "t", "type": "test.trigger" },
            { "id": "a", "type": "test.echo", "config": { "msg": "x" } },
            { "id": "a", "type": "test.echo", "config": { "msg": "x" } }
        ],
        "edges": [
            { "from": "t", "to": "nowhere" },
            { "from": "t", "fromPort": "sideways", "to": "a" },
            { "from": "a", "to": "a" }
        ]
    }));
    let issues = validate(&bad, &registry());
    for want in [
        "duplicate node id",
        "missing node",
        "unknown port `sideways`",
        "contains a loop",
    ] {
        assert!(
            issues.iter().any(|i| i.message.contains(want)),
            "{want}: {issues:?}"
        );
    }
    assert!(blocks_test_run(&issues) && has_errors(&issues));
}
