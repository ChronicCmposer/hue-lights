use crate::{
    DeployConfig, DEFAULT_CTR, DEFAULT_ETC_ROOT, DEFAULT_SYSTEMD_CREDS, DEFAULT_VAR_LIB,
};
use std::fmt;
use std::path::PathBuf;

pub const USAGE: &str = "usage: hue-lights-mcp-deploy [--root <path>] [--var-lib <path>] [--etc-root <path>] [--ctr <path>] [--systemd-creds <path>]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Run(DeployConfig),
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

fn option_value(
    args: &[String],
    index: usize,
    flag: &str,
    description: &str,
) -> Result<String, CliError> {
    let Some(value) = args.get(index + 1) else {
        return Err(CliError::new(format!("{flag} requires {description}")));
    };
    if value.is_empty() || value.starts_with("--") {
        return Err(CliError::new(format!("{flag} requires {description}")));
    }
    Ok(value.clone())
}

pub fn parse_args(
    args: &[String],
    default_root: Option<PathBuf>,
) -> Result<Command, CliError> {
    if args.iter().any(|arg| arg == "--help") {
        return Ok(Command::Help);
    }
    let mut root = None;
    let mut var_lib = None;
    let mut etc_root = None;
    let mut ctr = None;
    let mut systemd_creds = None;
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        match argument.as_str() {
            "--root" => {
                if root.is_some() {
                    return Err(CliError::new("--root may only be specified once"));
                }
                root = Some(PathBuf::from(option_value(
                    args,
                    index,
                    "--root",
                    "a deployment root path",
                )?));
                index += 2;
            }
            "--var-lib" => {
                if var_lib.is_some() {
                    return Err(CliError::new("--var-lib may only be specified once"));
                }
                var_lib = Some(PathBuf::from(option_value(
                    args,
                    index,
                    "--var-lib",
                    "a path",
                )?));
                index += 2;
            }
            "--etc-root" => {
                if etc_root.is_some() {
                    return Err(CliError::new("--etc-root may only be specified once"));
                }
                etc_root = Some(PathBuf::from(option_value(
                    args,
                    index,
                    "--etc-root",
                    "a path",
                )?));
                index += 2;
            }
            "--ctr" => {
                if ctr.is_some() {
                    return Err(CliError::new("--ctr may only be specified once"));
                }
                ctr = Some(PathBuf::from(option_value(
                    args,
                    index,
                    "--ctr",
                    "an executable path",
                )?));
                index += 2;
            }
            "--systemd-creds" => {
                if systemd_creds.is_some() {
                    return Err(CliError::new(
                        "--systemd-creds may only be specified once",
                    ));
                }
                systemd_creds = Some(PathBuf::from(option_value(
                    args,
                    index,
                    "--systemd-creds",
                    "an executable path",
                )?));
                index += 2;
            }
            value if value.starts_with('-') => {
                return Err(CliError::new(format!("unknown argument: {value}")));
            }
            _ => return Err(CliError::new("unexpected positional arguments")),
        }
    }
    let root = root.or(default_root).ok_or_else(|| {
        CliError::new("--root is required when the deploy executable directory cannot be resolved")
    })?;
    let config = DeployConfig::new(root)
        .with_var_lib(var_lib.unwrap_or_else(|| PathBuf::from(DEFAULT_VAR_LIB)))
        .with_etc_root(etc_root.unwrap_or_else(|| PathBuf::from(DEFAULT_ETC_ROOT)))
        .with_ctr(ctr.unwrap_or_else(|| PathBuf::from(DEFAULT_CTR)))
        .with_systemd_creds(
            systemd_creds.unwrap_or_else(|| PathBuf::from(DEFAULT_SYSTEMD_CREDS)),
        );
    Ok(Command::Run(config))
}

pub fn help_text() -> String {
    format!(
        "{USAGE}\n\nDeploy the Hue Lights MCP server from an extracted deployment archive.\n\nOptions:\n  --root <path>           Deployment root (default: directory containing this executable).\n  --var-lib <path>        Root for state, data, and plugin staging (default: {DEFAULT_VAR_LIB}).\n  --etc-root <path>       Root for the systemd unit and encrypted credential (default: {DEFAULT_ETC_ROOT}).\n  --ctr <path>            containerd ctr executable (default: {DEFAULT_CTR}).\n  --systemd-creds <path>  systemd-creds executable (default: {DEFAULT_SYSTEMD_CREDS}).\n\nEnvironment:\n  HUE_APPLICATION_KEY      Hue application key for the encrypted credential.\n  HUE_BRIDGE_CERT_SHA256   Bridge certificate SHA-256 for the encrypted credential."
    )
}
