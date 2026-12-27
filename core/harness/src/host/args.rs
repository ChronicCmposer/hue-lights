use std::fmt;

pub const USAGE: &str =
    "usage: hue-harness [--help | --version | [--config <path>] [--bridge <host[:port]>] [prompt]]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOptions {
    pub config_path: Option<String>,
    pub bridge: Option<String>,
    pub prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Run(RunOptions),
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
    let mut config_path = None;
    let mut bridge = None;
    let mut prompt = None;
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        match argument.as_str() {
            "--config" => {
                if config_path.is_some() {
                    return Err(CliError::new("--config may only be specified once"));
                }
                let value = option_value(args, index, "--config requires a path")?;
                config_path = Some(value);
                index += 2;
            }
            "--bridge" => {
                if bridge.is_some() {
                    return Err(CliError::new("--bridge may only be specified once"));
                }
                let value = option_value(args, index, "--bridge requires a host[:port]")?;
                bridge = Some(value);
                index += 2;
            }
            value if value.starts_with('-') => {
                return Err(CliError::new(format!("unknown argument: {value}")));
            }
            value => {
                if prompt.is_some() {
                    return Err(CliError::new("unexpected extra arguments"));
                }
                if value.is_empty() {
                    return Err(CliError::new("prompt must not be empty"));
                }
                prompt = Some(value.to_owned());
                index += 1;
            }
        }
    }
    Ok(Command::Run(RunOptions {
        config_path,
        bridge,
        prompt,
    }))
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
        "{USAGE}\n\nHue-lights harness command-line host.\n\nOptions:\n  --help                  Show this help.\n  --version               Show version and commit.\n  --config <path>         Use the given config file.\n  --bridge <host[:port]>  Use the given Hue bridge endpoint.\n\nArguments:\n  prompt                  Run one prompt and exit; otherwise read a line-based REPL from stdin."
    )
}

pub fn version_text(version: &str, commit: &str) -> String {
    format!("hue-harness {version} ({commit})")
}
