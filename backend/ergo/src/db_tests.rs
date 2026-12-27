//! The database when its contents, or its settings, aren't what ergo wrote.

use ergo_core::{Graph, RunSink, RunStart, RunStatus};
use serde_json::{Value, json};

use crate::db::Db;
use crate::test_support::{graph, temp_dir};

fn start_run(db: &Db, id: &str) -> RunStart {
    let run = RunStart {
        id: id.into(),
        workflow_id: "wf".into(),
        version: 1,
        trigger_node: "t".into(),
        trigger: json!({ "kind": "manual" }),
        started_at: chrono::Utc::now(),
    };
    db.run_started(&run);
    run
}

#[test]
fn everything_survives_a_restart() {
    let dir = temp_dir();
    let g = graph(json!({ "nodes": [{ "id": "t", "type": "trigger.manual" }] }));
    {
        let db = Db::open(&dir).unwrap();
        db.create_workflow("wf", "Hall", &g).unwrap();
        db.activate("wf", &g).unwrap();
        start_run(&db, "r1");
    }
    let db = Db::open(&dir).unwrap();
    assert_eq!(db.active_graph("wf").unwrap(), Some((1, g)));
    // The run that was in progress will never finish.
    assert_eq!(db.mark_interrupted().unwrap(), 1);
    let (run, _) = db.get_run("r1").unwrap().unwrap();
    assert_eq!(run.status, "interrupted");
    assert!(run.finished_at.is_some());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_file_that_is_not_a_database_is_an_error() {
    let dir = temp_dir();
    std::fs::write(dir.join("ergo.db"), vec![b'x'; 8192]).unwrap();
    assert!(Db::open(&dir).is_err());
    let not_a_dir = dir.join("ergo.db");
    assert!(Db::open(&not_a_dir).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A row that can't be read must not hide the other workflows.
#[test]
fn a_garbled_row_does_not_take_the_list_down() {
    let dir = temp_dir();
    let db = Db::open(&dir).unwrap();
    db.create_workflow("good", "Good", &Graph::default())
        .unwrap();
    db.create_workflow("bad", "Bad", &Graph::default()).unwrap();
    db.activate("bad", &Graph::default()).unwrap();
    let conn = rusqlite::Connection::open(db.path()).unwrap();
    conn.execute_batch(
        "UPDATE workflows SET draft = '{\"nodes\": 7' WHERE id = 'bad';
         UPDATE workflow_versions SET graph = 'null';",
    )
    .unwrap();
    assert_eq!(db.list_workflows().unwrap().len(), 2);
    assert_eq!(db.active_workflows().unwrap()[0].graph, Graph::default());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn old_versions_are_dropped_but_the_live_one_stays() {
    let dir = temp_dir();
    let db = Db::open(&dir).unwrap();
    db.create_workflow("wf", "Hall", &Graph::default()).unwrap();
    for n in 1..=25 {
        assert_eq!(db.activate("wf", &Graph::default()).unwrap(), n);
    }
    let page = db
        .browse_rows("workflow_versions", 0, 100)
        .unwrap()
        .unwrap();
    assert_eq!(page.total, 20);
    assert_eq!(db.active_graph("wf").unwrap().unwrap().0, 25);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn any_retention_setting_is_safe() {
    let dir = temp_dir();
    let db = Db::open(&dir).unwrap();
    db.create_workflow("wf", "Hall", &Graph::default()).unwrap();
    start_run(&db, "r1");
    // "Keep them for ever", written as a very large number.
    assert_eq!(db.prune_runs(u32::MAX, u32::MAX).unwrap(), 0);
    assert_eq!(db.prune_runs(0, 0).unwrap(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn runs_of_a_deleted_workflow_are_dropped_quietly() {
    let dir = temp_dir();
    let db = Db::open(&dir).unwrap();
    // Deleted while running: nothing to attach these to, and no panic.
    let run = start_run(&db, "r1");
    db.run_skipped(&run, "already running");
    db.run_finished("r1", RunStatus::Failed, Some("x"));
    assert!(db.get_run("r1").unwrap().is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_viewer_shows_every_kind_of_value() {
    let dir = temp_dir();
    let db = Db::open(&dir).unwrap();
    let conn = rusqlite::Connection::open(db.path()).unwrap();
    conn.execute_batch(
        "CREATE TABLE \"odd \"\"name\" (a, b, c, d, e);
         INSERT INTO \"odd \"\"name\" VALUES (NULL, 1, 1.5, 'x', x'0102');",
    )
    .unwrap();
    let page = db.browse_rows("odd \"name", 0, 10).unwrap().unwrap();
    assert_eq!(
        page.rows[0],
        [
            Value::Null,
            json!(1),
            json!(1.5),
            json!("x"),
            json!("<2 bytes>")
        ]
    );
    let tables = db.browse_tables().unwrap();
    assert!(tables.iter().any(|t| t.name == "odd \"name" && t.rows == 1));
    std::fs::remove_dir_all(dir).unwrap();
}
