use std::fmt;
use std::path::PathBuf;

pub const USAGE: &str = "usage: hue-lights-mcp [--help | --version | [--bridge <host[:port]>] [--port <u16>] [--state-dir <path>]]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerOptions {
    bridge: Option<String>,
    port: u16,
    state_dir: Option<PathBuf>,
}

impl ServerOptions {
    pub fn new(bridge: Option<String>, port: u16, state_dir: Option<PathBuf>) -> Self {
        Self {
            bridge,
            port,
            state_dir,
        }
    }

    pub fn bridge(&self) -> Option<&str> {
        self.bridge.as_deref()
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn state_dir(&self) -> Option<&std::path::Path> {
        self.state_dir.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Run(ServerOptions),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    message: String,
}

impl CliError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

pub fn parse_args(args: &[String]) -> Result<Command, CliError> {
    if args.iter().any(|arg| arg == "--help") {
        return Ok(Command::Help);
    }
    if args.iter().any(|arg| arg == "--version") {
        return Ok(Command::Version);
    }
    let mut bridge = None;
    let mut port = None;
    let mut state_dir = None;
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        match argument.as_str() {
            "--bridge" => {
                if bridge.is_some() {
                    return Err(CliError::new("--bridge may only be specified once"));
                }
                let value = option_value(args, index, "--bridge requires a host[:port]")?;
                bridge = Some(value);
                index += 2;
            }
            "--port" => {
                if port.is_some() {
                    return Err(CliError::new("--port may only be specified once"));
                }
                let value = option_value(args, index, "--port requires a u16")?;
                let parsed = value
                    .parse::<u16>()
                    .map_err(|_| CliError::new("--port must be an integer from 0 to 65535"))?;
                port = Some(parsed);
                index += 2;
            }
            "--state-dir" => {
                if state_dir.is_some() {
                    return Err(CliError::new("--state-dir may only be specified once"));
                }
                let value = option_value(args, index, "--state-dir requires a path")?;
                state_dir = Some(PathBuf::from(value));
                index += 2;
            }
            value if value.starts_with('-') => {
                return Err(CliError::new(format!("unknown argument: {value}")));
            }
            _ => return Err(CliError::new("unexpected positional arguments")),
        }
    }
    Ok(Command::Run(ServerOptions::new(
        bridge,
        port.unwrap_or(0),
        state_dir,
    )))
}

fn option_value(
    args: &[String],
    index: usize,
    missing_message: &str,
) -> Result<String, CliError> {
    let Some(value) = args.get(index + 1) else {
        return Err(CliError::new(missing_message));
    };
    if value.is_empty() || value.starts_with("--") {
        return Err(CliError::new(missing_message));
    }
    Ok(value.clone())
}

pub fn help_text() -> String {
    format!(
        "{USAGE}\n\nHue Lights MCP server.\n\nOptions:\n  --help                   Show this help.\n  --version                Show version and commit.\n  --bridge <host[:port]>   Use the given Hue bridge endpoint.\n  --port <u16>             Bind a loopback MCP port (default 0 for ephemeral).\n  --state-dir <path>       Store state-updates.jsonl, tool-metrics.jsonl, and scheduler.json in this directory.\n\nEnvironment:\n  HUE_BRIDGE_CERT_SHA256   Required bridge certificate SHA-256 (64 lowercase hex).\n  HUE_APPLICATION_KEY      Required Hue application key.\n  HUE_BRIDGE_HOST          Optional bridge endpoint when --bridge is absent.\n  XDG_STATE_HOME           Optional base for hue-lights/state-updates.jsonl.\n  XDG_DATA_HOME            Optional base for hue-lights/scheduler.json.\n\nBridge order: --bridge, HUE_BRIDGE_HOST, SSDP discovery."
    )
}

pub fn version_text(version: &str, commit: &str) -> String {
    format!("hue-lights-mcp {version} ({commit})")
}
