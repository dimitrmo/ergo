//! The ergo binary itself: its commands, and serving, stopping and crashing.
#![cfg(unix)]

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ergo-cli-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// ergo with nothing taken from the environment but what is set here.
fn ergo(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ergo"));
    for (key, _) in std::env::vars() {
        if key.starts_with("ERGO_") || key == "SUPERVISOR_TOKEN" {
            cmd.env_remove(key);
        }
    }
    cmd.env("ERGO_DATA_DIR", dir)
        .env("ERGO_HA_URL", "http://127.0.0.1:1")
        .stdin(Stdio::null());
    cmd
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn check(graph: &str) -> Output {
    let dir = Dir::new();
    let file = dir.file("wf.json", graph);
    ergo(&dir.0).arg("check").arg(file).output().unwrap()
}

#[test]
fn check_validates_a_workflow_file() {
    let out = check(r#"{ "nodes": [{ "id": "t", "type": "trigger.manual" }] }"#);
    assert!(out.status.success());
    assert_eq!(text(&out.stdout).trim(), "ok");

    let out = check(r#"{ "nodes": [{ "id": "a", "type": "nope" }] }"#);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stdout).contains("unknown node type"));

    let out = check("not json");
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("parsing workflow JSON"));
    let out = ergo(Path::new("/tmp"))
        .args(["check", "/nope.json"])
        .output()
        .unwrap();
    assert!(text(&out.stderr).contains("reading /nope.json"));
}

#[test]
fn migrate_makes_a_database_and_export_reads_it() {
    let dir = Dir::new();
    assert!(ergo(&dir.0).arg("migrate").status().unwrap().success());
    assert!(dir.0.join("ergo.db").exists());
    let out = ergo(&dir.0).arg("export").output().unwrap();
    let file: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(file["format"], "ergo.workflows");
    assert_eq!(file["workflows"], json!([]));
}

/// A running server, listening on a socket in its data folder.
struct Server {
    child: Child,
    socket: PathBuf,
}

impl Server {
    fn start(dir: &Path, configure: impl FnOnce(&mut Command)) -> Self {
        let socket = dir.join("run").join("api.sock");
        let mut cmd = ergo(dir);
        cmd.env("ERGO_SOCKET", &socket)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure(&mut cmd);
        let mut server = Self {
            child: cmd.spawn().unwrap(),
            socket,
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while !matches!(server.request("GET", "/health", ""), Some((200, _))) {
            assert!(server.child.try_wait().unwrap().is_none(), "it stopped");
            assert!(Instant::now() < deadline, "it never answered");
            std::thread::sleep(Duration::from_millis(20));
        }
        server
    }

    fn request(&self, method: &str, path: &str, body: &str) -> Option<(u16, Value)> {
        let mut s = UnixStream::connect(&self.socket).ok()?;
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\
             content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
        .ok()?;
        let mut answer = String::new();
        s.read_to_string(&mut answer).ok()?;
        let status = answer.split(' ').nth(1)?.parse().ok()?;
        let body = answer.split_once("\r\n\r\n")?.1;
        Some((status, serde_json::from_str(body).unwrap_or(Value::Null)))
    }

    fn json(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, v) = self.request(method, path, &body.to_string()).unwrap();
        assert_eq!(status, 200, "{method} {path}: {v}");
        v
    }

    fn signal(&mut self, signal: &str) -> std::process::ExitStatus {
        let pid = self.child.id().to_string();
        assert!(
            Command::new("kill")
                .args([signal, &pid])
                .status()
                .unwrap()
                .success()
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "it didn't stop on {signal}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn stops_cleanly_when_asked() {
    let dir = Dir::new();
    let mut server = Server::start(&dir.0, |_| {});
    assert!(server.signal("-TERM").success());
    assert!(!server.socket.exists(), "the socket is cleaned up");
}

/// Power cuts happen. What was saved is there again, what was running is
/// marked as interrupted, and the workflow can run again.
#[test]
fn comes_back_after_being_killed_in_the_middle_of_a_run() {
    let dir = Dir::new();
    let mut server = Server::start(&dir.0, |_| {});
    let wf = server.json(
        "POST",
        "/api/workflows",
        json!({ "name": "Slow", "draft": {
            "nodes": [
                { "id": "t", "type": "trigger.manual" },
                { "id": "d", "type": "flow.delay", "config": { "amount": 1, "unit": "hours" } },
            ],
            "edges": [{ "from": "t", "to": "d" }] } }),
    );
    let path = format!("/api/workflows/{}", wf["workflow"]["id"].as_str().unwrap());
    server.json("POST", &format!("{path}/activate"), json!({}));
    let run = server.json("POST", &format!("{path}/run"), json!({}));
    let run = format!("/api/runs/{}", run["run_id"].as_str().unwrap());
    assert_eq!(
        server.json("GET", &run, json!({}))["run"]["status"],
        "running"
    );
    assert!(!server.signal("-KILL").success());
    assert!(
        server.socket.exists(),
        "a killed ergo leaves its socket behind"
    );

    let server = Server::start(&dir.0, |_| {});
    assert_eq!(
        server.json("GET", &run, json!({}))["run"]["status"],
        "interrupted"
    );
    let again = server.json("POST", &format!("{path}/run"), json!({}));
    assert_eq!(again["outcome"], "started");
}

/// Settings nobody should make must not keep ergo from starting.
#[test]
fn starts_with_odd_settings_and_reports_a_broker_it_cannot_use() {
    let dir = Dir::new();
    dir.file("options.json", "{ this is not JSON");
    dir.file("push.key", "cut short");
    let server = Server::start(&dir.0, |cmd| {
        cmd.env("ERGO_LOG", "=nonsense=")
            .env("ERGO_TZ", "Atlantis/Capital")
            .env("ERGO_MQTT_URL", "mqtts://broker")
            .env("ERGO_MAX_CONCURRENT_RUNS", usize::MAX.to_string())
            .env("ERGO_TEMP_SPACE_MB", u64::MAX.to_string())
            .env("ERGO_RUN_RETENTION_DAYS", u32::MAX.to_string());
    });
    let (status, ready) = server.request("GET", "/ready", "").unwrap();
    assert_eq!(status, 503);
    assert_eq!(ready["checks"]["scheduler"]["time_zone"], "UTC");
    let error = ready["checks"]["mqtt"]["error"].as_str().unwrap();
    assert!(error.contains("mqtts"), "{error}");
}

#[test]
fn options_that_cannot_be_read_are_mentioned() {
    let dir = Dir::new();
    dir.file("options.json", "{ this is not JSON");
    let out = ergo(&dir.0).arg("export").output().unwrap();
    assert!(out.status.success());
    let log = text(&out.stderr);
    assert!(log.contains("options.json"), "{log}");
}

#[test]
fn a_damaged_database_stops_it_with_a_clear_message() {
    let dir = Dir::new();
    dir.file("ergo.db", &"garbage ".repeat(1024));
    let out = ergo(&dir.0).output().unwrap();
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("not a database"), "{out:?}");
}

#[test]
fn a_port_in_use_stops_it_with_a_clear_message() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let bind = taken.local_addr().unwrap().to_string();
    let dir = Dir::new();
    let out = ergo(&dir.0).env("ERGO_BIND", &bind).output().unwrap();
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains(&format!("binding {bind}")));
}
