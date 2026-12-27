//! Where settings come from: flags, then the add-on's options, then defaults.

use clap::{CommandFactory, FromArgMatches};

use crate::config::{Cli, Config, MqttSetting};
use crate::test_support::temp_dir;

/// Reads no ERGO_* variables: `make` passes on those in a developer's .env.
fn resolve(options: Option<&str>, args: &[&str]) -> Config {
    let dir = temp_dir();
    if let Some(text) = options {
        std::fs::write(dir.join("options.json"), text).unwrap();
    }
    let dir_arg = format!("--data-dir={}", dir.display());
    let args = ["ergo", &dir_arg].into_iter().chain(args.iter().copied());
    let cli = Cli::command().mut_args(|a| a.env(None::<&str>));
    let cli = Cli::from_arg_matches(&cli.get_matches_from(args)).unwrap();
    let cfg = Config::resolve(&cli);
    std::fs::remove_dir_all(dir).unwrap();
    cfg
}

#[test]
fn defaults_differ_for_the_add_on() {
    let cfg = resolve(None, &[]);
    assert_eq!(cfg.ha_url, "http://localhost:8123");
    assert_eq!((cfg.max_concurrent_runs, cfg.temp_space_mb), (20, 2048));
    assert_eq!((cfg.run_retention_days, cfg.run_retention_max), (7, 1000));
    assert_eq!(cfg.bind.to_string(), "127.0.0.1:8100");

    let cfg = resolve(None, &["--supervisor-token=s"]);
    assert!(cfg.addon);
    assert_eq!(cfg.ha_url, "http://supervisor/core");
    assert_eq!(cfg.ha_token.as_deref(), Some("s"));
}

#[test]
fn flags_win_over_options_which_win_over_defaults() {
    let options = r#"{ "log_level": "debug", "mqtt_url": "auto", "max_concurrent_runs": 5,
                       "temp_space_mb": 64, "sidebar_icon": true }"#;
    let cfg = resolve(Some(options), &["--max-concurrent-runs=9"]);
    assert_eq!(cfg.log, "debug");
    assert_eq!(cfg.mqtt, MqttSetting::Auto);
    assert_eq!((cfg.max_concurrent_runs, cfg.temp_space_mb), (9, 64));
}

#[test]
fn unreadable_options_fall_back_to_the_defaults() {
    for text in ["", "{", "[]", r#"{ "max_concurrent_runs": "many" }"#] {
        assert_eq!(resolve(Some(text), &[]).max_concurrent_runs, 20, "{text}");
    }
}

#[test]
fn zero_and_enormous_limits_are_brought_into_range() {
    let cfg = resolve(None, &["--max-concurrent-runs=0", "--temp-space-mb=0"]);
    assert_eq!((cfg.max_concurrent_runs, cfg.temp_space_mb), (1, 1));
    let huge = format!("--max-concurrent-runs={}", usize::MAX);
    assert!(resolve(None, &[&huge]).max_concurrent_runs <= 10_000);
}
