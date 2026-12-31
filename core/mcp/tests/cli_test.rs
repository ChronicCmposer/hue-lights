use std::collections::HashMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use hue_mcp::{
    Command as CliCommand, ServerOptions, help_text, parse_args, resolve_paths, version_text,
};

const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";
const FINGERPRINT: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn parse_args_defaults_and_explicit_options() {
    let defaults = parse_args(&args(&[])).expect("defaults");
    assert_eq!(
        defaults,
        CliCommand::Run(ServerOptions::new(None, 0, None))
    );
    let explicit = parse_args(&args(&[
        "--bridge",
        "192.0.2.10",
        "--port",
        "18080",
        "--state-dir",
        "/tmp/opencode/hue-mcp",
    ]))
    .expect("explicit options");
    let CliCommand::Run(options) = explicit else {
        panic!("expected run command");
    };
    assert_eq!(options.bridge(), Some("192.0.2.10"));
    assert_eq!(options.port(), 18080);
    assert_eq!(options.state_dir(), Some(Path::new("/tmp/opencode/hue-mcp")));
    assert_eq!(parse_args(&args(&["--bridge", "host", "--help"])), Ok(CliCommand::Help));
    assert_eq!(parse_args(&args(&["--version"])), Ok(CliCommand::Version));
    let usage = help_text();
    assert!(usage.contains("--bridge"));
    assert!(usage.contains("--state-dir"));
    assert_eq!(version_text("1.2.3", "abc"), "hue-lights-mcp 1.2.3 (abc)");
}

#[test]
fn parse_args_rejects_invalid_values() {
    for invalid in [
        args(&["--port", "70000"]),
        args(&["--port", "not-a-number"]),
        args(&["--port"]),
        args(&["--bridge"]),
        args(&["--state-dir"]),
        args(&["--bridge", "one", "--bridge", "two"]),
        args(&["--port", "1", "--port", "2"]),
        args(&["--state-dir", "a", "--state-dir", "b"]),
        args(&["--unknown"]),
        args(&["positional"]),
    ] {
        assert!(parse_args(&invalid).is_err(), "{invalid:?}");
    }
}

#[test]
fn state_paths_prefer_state_dir_and_environment() {
    let state_dir = Path::new("/tmp/opencode/state-dir");
    let paths = resolve_paths(Some(state_dir), &|name| {
        let mut values = HashMap::new();
        values.insert("HUE_STATE_LOG".to_owned(), "/ignored/state.jsonl".to_owned());
        values.get(name).cloned()
    })
    .expect("state dir paths");
    assert_eq!(paths.state_log(), state_dir.join("state-updates.jsonl"));
    assert_eq!(paths.metrics_log(), state_dir.join("tool-metrics.jsonl"));
    assert_eq!(paths.scheduler(), state_dir.join("scheduler.json"));
    let mut env = HashMap::new();
    env.insert("HUE_STATE_LOG".to_owned(), "/var/log/hue/state.jsonl".to_owned());
    env.insert("XDG_DATA_HOME".to_owned(), "/data".to_owned());
    let paths = resolve_paths(None, &|name| env.get(name).cloned()).expect("env paths");
    assert_eq!(
        paths.state_log(),
        PathBuf::from("/var/log/hue/state.jsonl")
    );
    assert_eq!(
        paths.metrics_log(),
        PathBuf::from("/var/log/hue/tool-metrics.jsonl")
    );
    assert_eq!(
        paths.scheduler(),
        PathBuf::from("/data/hue-lights/scheduler.json")
    );
    let mut home = HashMap::new();
    home.insert("HOME".to_owned(), "/home/tester".to_owned());
    let paths = resolve_paths(None, &|name| home.get(name).cloned()).expect("home paths");
    assert_eq!(
        paths.state_log(),
        PathBuf::from("/home/tester/.local/state/hue-lights/state-updates.jsonl")
    );
    assert_eq!(
        paths.scheduler(),
        PathBuf::from("/home/tester/.local/share/hue-lights/scheduler.json")
    );
    assert!(resolve_paths(None, &|_| None).is_err());
}

fn binary_path() -> PathBuf {
    PathBuf::from(std::env::var("MCP_BIN").expect("MCP_BIN environment variable"))
}

fn run_binary(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(binary_path());
    command.args(args);
    command.env_clear();
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    command.stdin(Stdio::null());
    for (name, value) in envs {
        command.env(name, value);
    }
    command.output().expect("run MCP binary")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn binary_help_version_and_invalid_arguments() {
    let help = run_binary(&["--help"], &[]);
    assert_eq!(help.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("usage: hue-lights-mcp"), "{stdout}");
    let version = run_binary(&["--version"], &[]);
    assert_eq!(version.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&version.stdout);
    assert!(stdout.starts_with("hue-lights-mcp "), "{stdout}");
    let invalid = run_binary(&["--bogus"], &[]);
    assert_eq!(invalid.status.code(), Some(2));
    let text = stderr(&invalid);
    assert!(text.contains("unknown argument: --bogus"), "{text}");
    assert!(text.contains("usage: hue-lights-mcp"), "{text}");
}

#[test]
fn binary_startup_failures_exit_nonzero() {
    let missing = run_binary(&["--bridge", "127.0.0.1:1", "--port", "0"], &[]);
    assert_eq!(missing.status.code(), Some(1));
    let text = stderr(&missing);
    assert!(text.contains("startup failed"), "{text}");
    assert!(text.contains("missing HUE_BRIDGE_CERT_SHA256"), "{text}");
    let invalid_cert = run_binary(
        &["--bridge", "127.0.0.1:1", "--port", "0"],
        &[
            ("HUE_BRIDGE_CERT_SHA256", "not-a-fingerprint"),
            ("HUE_APPLICATION_KEY", APP_KEY),
        ],
    );
    assert_eq!(invalid_cert.status.code(), Some(1));
    let text = stderr(&invalid_cert);
    assert!(text.contains("invalid HUE_BRIDGE_CERT_SHA256"), "{text}");
    let listener = TcpListener::bind("127.0.0.1:0").expect("occupy port");
    let port = listener.local_addr().expect("occupied address").port();
    let port_text = port.to_string();
    let temp = std::env::temp_dir().join(format!("hue-mcp-cli-{}", std::process::id()));
    std::fs::create_dir_all(&temp).expect("temp dir");
    let state_dir = temp.display().to_string();
    let occupied = run_binary(
        &[
            "--bridge",
            "127.0.0.1:1",
            "--port",
            &port_text,
            "--state-dir",
            &state_dir,
        ],
        &[
            ("HUE_BRIDGE_CERT_SHA256", FINGERPRINT),
            ("HUE_APPLICATION_KEY", APP_KEY),
        ],
    );
    let _ = std::fs::remove_dir_all(&temp);
    assert_eq!(occupied.status.code(), Some(1), "{}", stderr(&occupied));
    let text = stderr(&occupied);
    assert!(text.contains("failed to bind loopback HTTP listener"), "{text}");
    assert!(!text.contains(APP_KEY), "{text}");
}
