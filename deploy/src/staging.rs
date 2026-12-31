use crate::fsutil::{atomic_write, ensure_dir, read_limited_regular, require_regular_nonempty};
use crate::DeployConfig;

pub const PLUGIN_SOURCE_REL: &str = "plugins/hue-lights-mcp/index.js";
pub const UNIT_SOURCE_REL: &str = "systemd/hue-lights-mcp.service";
pub const BUILD_INFO_SOURCE_REL: &str = "BUILD-INFO.txt";
pub const PLUGIN_DIR_REL: &str = "opencode/plugins/hue-lights-mcp";
pub const SMALL_FILE_LIMIT: u64 = 32 * 1024 * 1024;
pub const UNIT_LIMIT: u64 = 1024 * 1024;
pub const GUIDANCE: &str = "deployment files staged; systemctl was not run. To load the unit and restart the service:\n  sudo systemctl daemon-reload\n  sudo systemctl enable hue-lights-mcp.service\n  sudo systemctl restart hue-lights-mcp.service\n";

pub(crate) fn validate_sources(config: &DeployConfig) -> Result<(), String> {
    require_regular_nonempty(&config.plugin_source(), "plugin bundle")?;
    require_regular_nonempty(&config.unit_source(), "systemd unit")?;
    require_regular_nonempty(&config.container_archive_source(), "container image archive")?;
    require_regular_nonempty(&config.build_info_source(), "build info")?;
    Ok(())
}

pub(crate) fn stage_files(config: &DeployConfig) -> Result<(), String> {
    let plugin = read_limited_regular(&config.plugin_source(), "plugin bundle", SMALL_FILE_LIMIT)?;
    let unit = read_limited_regular(&config.unit_source(), "systemd unit", UNIT_LIMIT)?;

    ensure_dir(&config.plugin_dir(), 0o755)?;
    atomic_write(&config.plugin_file(), &plugin, 0o644)?;

    ensure_dir(&config.unit_dir(), 0o755)?;
    atomic_write(&config.unit_file(), &unit, 0o644)?;

    ensure_dir(&config.server_dir(), 0o755)?;
    ensure_dir(&config.state_dir(), 0o700)?;
    ensure_dir(&config.data_dir(), 0o700)?;
    Ok(())
}
