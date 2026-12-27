mod api;
mod config;
mod db;
mod ha;
mod mqtt;
mod triggers;

#[cfg(test)]
mod api_tests;
#[cfg(test)]
mod config_tests;
#[cfg(test)]
mod db_tests;
#[cfg(test)]
mod ha_tests;
#[cfg(test)]
mod mqtt_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod triggers_tests;

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use clap::Parser;
use ergo_core::{Engine, Graph, TempSpace, has_errors, validate};
use ergo_nodes::{PushStore, PushSubscription, WebPush};
use tokio::net::TcpListener;
use tower_http::trace::TraceLayer;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use crate::config::{Cli, Cmd, Config, MqttSetting};
use crate::db::Db;
use crate::ha::Ha;
use crate::mqtt::{Broker, Mqtt};
use crate::triggers::Triggers;

const NODE_TIMEOUT: Duration = Duration::from_secs(30);

/// Free space downloads leave on the data disk, for SQLite and HA backups.
const TEMP_KEEP_FREE: u64 = 256 * 1024 * 1024;

#[tokio::main]
async fn main() -> Result<()> {
    // reqwest is built with `rustls-no-provider` (ergo-nodes picks ring for its
    // own client), so every other client needs ring as the process default.
    // Deprecated by rustls, but kept on purpose: see `tls_config` in ergo-nodes.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cli = Cli::parse();
    let cfg = Config::resolve(&cli);
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_new(&cfg.log).unwrap_or_else(|_| EnvFilter::new("info")))
        .with_target(false)
        .init();

    match cli.cmd.unwrap_or(Cmd::Serve) {
        Cmd::Serve => serve(cfg).await,
        Cmd::Migrate => {
            Db::open(&cfg.data_dir)?;
            info!("database is up to date");
            Ok(())
        }
        Cmd::Check { file } => check(&file),
        Cmd::Export { include_secrets } => {
            let db = Db::open(&cfg.data_dir)?;
            let registry = offline_registry()?;
            let workflows = db
                .list_workflows()?
                .into_iter()
                .map(|wf| api::exported(&registry, wf.name, wf.draft, include_secrets))
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&api::ExportFile::new(workflows))?
            );
            Ok(())
        }
    }
}

/// For `check`: step types only, no browsers to push to.
struct NoSubscriptions;

impl PushStore for NoSubscriptions {
    fn subscriptions(&self) -> std::result::Result<Vec<PushSubscription>, String> {
        Ok(vec![])
    }
    fn forget(&self, _: &str) {}
}

/// ergo's private VAPID key, made on first start. It lives in its own file
/// (readable by ergo only) rather than the database, so the Database page
/// never shows it; HA backups still include it.
///
/// A key that can't be used (an empty or cut-short file, say after the disk
/// filled up) is moved aside to push.key.bad and replaced, so ergo still
/// starts; browsers then have to turn notifications on again. A file that
/// can't be read at all (permissions) stops start-up instead of being
/// replaced.
fn push_key(data_dir: &std::path::Path) -> Result<Vec<u8>> {
    let path = data_dir.join("push.key");
    match std::fs::read(&path) {
        Ok(key) => match WebPush::check_key(&key) {
            Ok(()) => return Ok(key),
            Err(e) => {
                let bad = data_dir.join("push.key.bad");
                std::fs::rename(&path, &bad)
                    .with_context(|| format!("moving {} aside", path.display()))?;
                warn!(
                    error = %e,
                    kept = %bad.display(),
                    "the web push key can't be used; making a new one, so browsers must turn notifications on again"
                );
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    }
    let key = WebPush::generate_key();
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    std::io::Write::write_all(&mut opts.open(&path)?, &key)
        .with_context(|| format!("writing {}", path.display()))?;
    info!("made a new web push key");
    Ok(key)
}

/// Every step type, MQTT included, whatever this install's options, for the
/// commands that only need the types (`check`, `export`): an HA client that
/// never connects, MQTT off, a throwaway push key.
fn offline_registry() -> Result<ergo_core::Registry> {
    let (ha, _) = Ha::new("http://localhost:8123", None, chrono_tz::UTC)?;
    let push = WebPush::new(&WebPush::generate_key(), Arc::new(NoSubscriptions))
        .map_err(|e| anyhow!(e))?;
    Ok(ergo_nodes::registry(
        Some(Mqtt::disabled(None)),
        ha,
        Arc::new(push),
    ))
}

/// Validates a workflow graph file; exits non-zero on errors (useful in CI).
fn check(file: &std::path::Path) -> Result<()> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let graph: Graph = serde_json::from_str(&text).context("parsing workflow JSON")?;
    let registry = offline_registry()?;
    let issues = validate(&graph, &registry);
    for issue in &issues {
        println!(
            "{:?} {}: {}",
            issue.severity,
            issue.node.as_deref().unwrap_or("-"),
            issue.message
        );
    }
    if has_errors(&issues) {
        std::process::exit(1);
    }
    println!("ok");
    Ok(())
}

/// How long startup waits for the broker. It covers a broker that starts
/// alongside ergo, and stays well inside the container healthcheck's grace.
const MQTT_CONNECT_WAIT: Duration = Duration::from_secs(20);

/// Connects to the broker `mqtt_url` names, checking the setting first.
/// MQTT is turned on only with a working connection; otherwise this returns
/// None and, unless MQTT was turned off on purpose, why.
async fn connect_mqtt(cfg: &Config) -> (Option<Arc<Mqtt>>, Option<String>) {
    let broker = match &cfg.mqtt {
        MqttSetting::Off => {
            info!("MQTT is turned off");
            return (None, None);
        }
        MqttSetting::Url(url) => Broker::parse(url).map_err(|e| e.to_string()),
        MqttSetting::Auto => match &cfg.supervisor_token {
            None => Err("mqtt_url is auto, but only the add-on can look up a broker; set a broker URL".into()),
            Some(token) => match Broker::discover(token).await {
                Ok(Some(b)) => Ok(b),
                Ok(None) => Err(
                    "no MQTT broker found; install the Mosquitto add-on or set mqtt_url to a broker URL"
                        .into(),
                ),
                Err(e) => Err(format!("looking up the MQTT broker failed: {e}")),
            },
        },
    };
    let result = match broker {
        Ok(b) => Mqtt::connect(b, MQTT_CONNECT_WAIT).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(mqtt) => (Some(mqtt), None),
        Err(e) => {
            error!(error = %e, "MQTT stays off; fix mqtt_url and restart ergo");
            (None, Some(e))
        }
    }
}

async fn serve(cfg: Config) -> Result<()> {
    info!(
        version = env!("CARGO_PKG_VERSION"),
        addon = cfg.addon,
        data = %cfg.data_dir.display(),
        "starting ergo"
    );
    let db = Arc::new(Db::open(&cfg.data_dir)?);
    let interrupted = db.mark_interrupted()?;
    if interrupted > 0 {
        warn!(
            runs = interrupted,
            "marked runs that were in progress at shutdown as interrupted"
        );
    }

    // HA's own time zone wins once connected; until then ERGO_TZ, else UTC.
    let fallback_tz = cfg
        .tz
        .as_deref()
        .and_then(|z| z.parse().ok())
        .unwrap_or(chrono_tz::UTC);
    let (ha, ha_commands) = Ha::new(&cfg.ha_url, cfg.ha_token.clone(), fallback_tz)?;
    tokio::spawn(ha.clone().run(ha_commands));

    let (mqtt, mqtt_error) = connect_mqtt(&cfg).await;
    let push = Arc::new(
        WebPush::new(&push_key(&cfg.data_dir)?, db.clone())
            .map_err(|e| anyhow!("web push key: {e}"))?,
    );
    let registry = Arc::new(ergo_nodes::registry(
        mqtt.clone()
            .map(|m| m as Arc<dyn ergo_nodes::MqttPublisher>),
        ha.clone(),
        push.clone(),
    ));
    // Large downloads go to <data>/tmp; each run's files are deleted when it
    // ends. All runs share temp_space_mb, and the disk keeps TEMP_KEEP_FREE.
    let temp = TempSpace::new(
        cfg.data_dir.join("tmp"),
        cfg.temp_space_mb * 1024 * 1024,
        TEMP_KEEP_FREE,
    );
    let engine = Engine::new(registry, db.clone(), cfg.max_concurrent_runs, NODE_TIMEOUT)
        .with_temp_space(temp);

    let triggers = Triggers::new(db.clone(), engine.clone(), ha.clone(), mqtt.clone());
    triggers.reload()?;
    tokio::spawn(triggers.clone().dispatch_state_changes());
    tokio::spawn(triggers.clone().dispatch_mqtt_messages());

    let retention_db = db.clone();
    let (days, max) = (cfg.run_retention_days, cfg.run_retention_max);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            match retention_db.prune_runs(days, max) {
                Ok(0) => {}
                Ok(n) => info!(runs = n, "pruned old runs"),
                Err(e) => error!(error = %e, "pruning runs"),
            }
        }
    });

    let state = Arc::new(api::AppState {
        db,
        engine,
        ha,
        mqtt,
        mqtt_error,
        triggers,
        push,
        started: Instant::now(),
        retention: (days, max),
    });
    // The UI is static files served by nginx, which also proxies /api,
    // /health and /ready here and enforces Ingress-only access.
    let app = api::router(state).layer(TraceLayer::new_for_http());

    match &cfg.socket {
        // The add-on: a Unix socket only nginx talks to. The API has no login
        // of its own, so it must not sit on a TCP port that workflow HTTP
        // steps (or a redirect they follow) could reach.
        #[cfg(unix)]
        Some(path) => {
            let listener = bind_socket(path)?;
            info!(socket = %path.display(), "listening");
            let served = axum::serve(listener, app)
                .with_graceful_shutdown(shutdown())
                .await;
            let _ = std::fs::remove_file(path);
            served?;
        }
        #[cfg(not(unix))]
        Some(_) => anyhow::bail!("--socket needs a Unix system"),
        None => {
            let listener = TcpListener::bind(cfg.bind)
                .await
                .with_context(|| format!("binding {}", cfg.bind))?;
            info!(addr = %cfg.bind, "listening");
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown())
                .await?;
        }
    }
    info!("stopped");
    Ok(())
}

/// Binds the API's Unix socket, replacing one left by an earlier run.
/// nginx's workers run as their own user, so the socket is open to every
/// process in the container; what keeps workflow steps out is that it is not
/// a TCP port.
#[cfg(unix)]
fn bind_socket(path: &std::path::Path) -> Result<tokio::net::UnixListener> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("removing {}", path.display())),
    }
    let listener = tokio::net::UnixListener::bind(path)
        .with_context(|| format!("binding {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))
        .with_context(|| format!("setting permissions on {}", path.display()))?;
    Ok(listener)
}

#[cfg(all(test, unix))]
mod socket_tests {
    use super::bind_socket;
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};

    #[tokio::test]
    async fn binds_the_socket_and_replaces_a_stale_one() {
        let dir = std::env::temp_dir().join(format!("ergo-sock-{}", uuid::Uuid::new_v4()));
        let path = dir.join("run").join("api.sock");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Left behind by a run that didn't shut down cleanly.
        std::fs::write(&path, b"stale").unwrap();

        let listener = bind_socket(&path).unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        assert!(meta.file_type().is_socket());
        assert_eq!(meta.permissions().mode() & 0o777, 0o666);

        // And it serves: a client gets through to the listener.
        let accept = tokio::spawn(async move { listener.accept().await.map(|_| ()) });
        tokio::net::UnixStream::connect(&path).await.unwrap();
        accept.await.unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

async fn shutdown() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    let term = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = term => {}
    }
    info!("shutting down");
}

#[cfg(test)]
mod push_key_tests {
    use super::push_key;
    use ergo_nodes::WebPush;

    fn dir() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ergo-pushkey-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn makes_a_key_once_and_keeps_it() {
        let d = dir();
        let first = push_key(&d).unwrap();
        assert!(WebPush::check_key(&first).is_ok());
        assert_eq!(push_key(&d).unwrap(), first);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn replaces_an_empty_or_cut_short_key() {
        for broken in [&[][..], &[7u8; 10][..], &[0u8; 32][..]] {
            let d = dir();
            std::fs::write(d.join("push.key"), broken).unwrap();
            let key = push_key(&d).unwrap();
            assert!(WebPush::check_key(&key).is_ok(), "{} bytes", broken.len());
            assert_eq!(std::fs::read(d.join("push.key")).unwrap(), key);
            assert_eq!(std::fs::read(d.join("push.key.bad")).unwrap(), broken);
            std::fs::remove_dir_all(&d).unwrap();
        }
    }
}
