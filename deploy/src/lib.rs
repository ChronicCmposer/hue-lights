mod cli;
mod credentials;
mod fsutil;
mod image;
mod process;
mod staging;

use std::io::Write;
use std::path::{Path, PathBuf};

pub use cli::{CliError, Command, USAGE, help_text, parse_args};
pub use credentials::{
    APPLICATION_KEY_ENV, CERT_SHA256_ENV, CREDENTIAL_FILE_NAME, CREDENTIAL_NAME,
};
pub use image::{IMAGE_ARCHIVE, IMAGE_REF};
pub use staging::{
    BUILD_INFO_SOURCE_REL, GUIDANCE, PLUGIN_DIR_REL, PLUGIN_SOURCE_REL, UNIT_SOURCE_REL,
};

pub const DEFAULT_VAR_LIB: &str = "/var/lib";
pub const DEFAULT_ETC_ROOT: &str = "/etc";
pub const DEFAULT_CTR: &str = "/usr/bin/ctr";
pub const DEFAULT_SYSTEMD_CREDS: &str = "/usr/bin/systemd-creds";
pub const VAR_LIB_ROOT_REL: &str = "hue-lights-mcp";
pub const STATE_DIR_REL: &str = "hue-lights-mcp/state";
pub const DATA_DIR_REL: &str = "hue-lights-mcp/data";
pub const PLUGIN_FILE_NAME: &str = "index.js";
pub const UNIT_REL: &str = "systemd/system/hue-lights-mcp.service";
pub const CREDENTIAL_DIR_REL: &str = "hue-lights-mcp/credentials";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployConfig {
    deployment_root: PathBuf,
    var_lib: PathBuf,
    etc_root: PathBuf,
    ctr: PathBuf,
    systemd_creds: PathBuf,
}

impl DeployConfig {
    pub fn new(deployment_root: impl Into<PathBuf>) -> Self {
        Self {
            deployment_root: deployment_root.into(),
            var_lib: PathBuf::from(DEFAULT_VAR_LIB),
            etc_root: PathBuf::from(DEFAULT_ETC_ROOT),
            ctr: PathBuf::from(DEFAULT_CTR),
            systemd_creds: PathBuf::from(DEFAULT_SYSTEMD_CREDS),
        }
    }

    pub fn with_var_lib(mut self, var_lib: impl Into<PathBuf>) -> Self {
        self.var_lib = var_lib.into();
        self
    }

    pub fn with_etc_root(mut self, etc_root: impl Into<PathBuf>) -> Self {
        self.etc_root = etc_root.into();
        self
    }

    pub fn with_ctr(mut self, ctr: impl Into<PathBuf>) -> Self {
        self.ctr = ctr.into();
        self
    }

    pub fn with_systemd_creds(mut self, systemd_creds: impl Into<PathBuf>) -> Self {
        self.systemd_creds = systemd_creds.into();
        self
    }

    pub fn deployment_root(&self) -> &Path {
        &self.deployment_root
    }

    pub fn var_lib(&self) -> &Path {
        &self.var_lib
    }

    pub fn etc_root(&self) -> &Path {
        &self.etc_root
    }

    pub fn ctr(&self) -> &Path {
        &self.ctr
    }

    pub fn systemd_creds(&self) -> &Path {
        &self.systemd_creds
    }

    pub fn plugin_source(&self) -> PathBuf {
        self.deployment_root.join(PLUGIN_SOURCE_REL)
    }

    pub fn unit_source(&self) -> PathBuf {
        self.deployment_root.join(UNIT_SOURCE_REL)
    }

    pub fn container_archive_source(&self) -> PathBuf {
        self.deployment_root.join(IMAGE_ARCHIVE)
    }

    pub fn build_info_source(&self) -> PathBuf {
        self.deployment_root.join(BUILD_INFO_SOURCE_REL)
    }

    pub fn plugin_dir(&self) -> PathBuf {
        self.var_lib.join(PLUGIN_DIR_REL)
    }

    pub fn plugin_file(&self) -> PathBuf {
        self.plugin_dir().join(PLUGIN_FILE_NAME)
    }

    pub fn server_dir(&self) -> PathBuf {
        self.var_lib.join(VAR_LIB_ROOT_REL)
    }

    pub fn state_dir(&self) -> PathBuf {
        self.var_lib.join(STATE_DIR_REL)
    }

    pub fn data_dir(&self) -> PathBuf {
        self.var_lib.join(DATA_DIR_REL)
    }

    pub fn unit_dir(&self) -> PathBuf {
        self.etc_root.join("systemd/system")
    }

    pub fn unit_file(&self) -> PathBuf {
        self.etc_root.join(UNIT_REL)
    }

    pub fn credential_dir(&self) -> PathBuf {
        self.etc_root.join(CREDENTIAL_DIR_REL)
    }

    pub fn credential_file(&self) -> PathBuf {
        self.credential_dir().join(CREDENTIAL_FILE_NAME)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeployOutcome {
    credential_updated: bool,
}

impl DeployOutcome {
    pub fn credential_updated(&self) -> bool {
        self.credential_updated
    }

    pub fn guidance(&self) -> &'static str {
        GUIDANCE
    }
}

pub fn run_deploy<F>(config: &DeployConfig, env: F) -> Result<DeployOutcome, String>
where
    F: Fn(&str) -> Option<String>,
{
    staging::validate_sources(config)?;
    let credential_plan = credentials::plan_credential(&config.credential_file(), &env)?;
    staging::stage_files(config)?;
    image::ImageImporter::new(config.ctr()).run(config.deployment_root())?;
    credentials::apply_credential(
        &credential_plan,
        &config.credential_file(),
        config.systemd_creds(),
    )?;
    Ok(DeployOutcome {
        credential_updated: credential_plan.updated(),
    })
}

pub fn run_cli<F>(
    args: &[String],
    env: F,
    default_root: Option<PathBuf>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8
where
    F: Fn(&str) -> Option<String>,
{
    match parse_args(args, default_root) {
        Err(error) => {
            let _ = writeln!(
                stderr,
                "hue-lights-mcp-deploy: {}\n{USAGE}",
                error.message()
            );
            2
        }
        Ok(Command::Help) => {
            let _ = writeln!(stdout, "{}", help_text());
            0
        }
        Ok(Command::Run(config)) => match run_deploy(&config, env) {
            Ok(outcome) => {
                let _ = stdout.write_all(outcome.guidance().as_bytes());
                0
            }
            Err(error) => {
                let _ = writeln!(stderr, "hue-lights-mcp-deploy: {error}");
                1
            }
        },
    }
}
