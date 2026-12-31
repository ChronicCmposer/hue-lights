use crate::fsutil::require_regular_nonempty;
use crate::process::{describe_streams, run_bounded, status_suffix};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const IMAGE_ARCHIVE: &str = "hue-lights-mcp-container.tar";
pub const IMAGE_REF: &str = "hue-lights-mcp:latest";
const DEFAULT_IMPORT_TIMEOUT: Duration = Duration::from_secs(600);
const TAG_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub(crate) struct ImageImporter {
    ctr: PathBuf,
    timeout: Duration,
}

impl ImageImporter {
    pub(crate) fn new(ctr: impl Into<PathBuf>) -> Self {
        Self {
            ctr: ctr.into(),
            timeout: DEFAULT_IMPORT_TIMEOUT,
        }
    }

    pub(crate) fn run(&self, deployment_root: &Path) -> Result<(), String> {
        let archive = deployment_root.join(IMAGE_ARCHIVE);
        require_regular_nonempty(&archive, "container image archive")?;
        self.import_archive(&archive)?;
        self.ensure_short_tag(IMAGE_REF)
    }

    fn import_archive(&self, archive_path: &Path) -> Result<(), String> {
        let args = vec![
            "images".to_string(),
            "import".to_string(),
            archive_path.display().to_string(),
        ];
        let command = format!("{} {}", self.ctr.display(), args.join(" "));
        let output = run_bounded(&self.ctr, &args, self.timeout).map_err(|error| {
            format!(
                "container image import failed for {}: `{command}`: {error}",
                archive_path.display()
            )
        })?;
        if !output.success() {
            return Err(format!(
                "container image import failed for {}: `{command}` failed{}: {}",
                archive_path.display(),
                status_suffix(output.code),
                describe_streams(&output)
            ));
        }
        Ok(())
    }

    fn list_images(&self) -> Result<String, String> {
        let args = vec![
            "images".to_string(),
            "ls".to_string(),
            "-q".to_string(),
        ];
        let command = format!("{} {}", self.ctr.display(), args.join(" "));
        let output = run_bounded(&self.ctr, &args, TAG_TIMEOUT).map_err(|error| {
            format!("could not list containerd images with `{command}`: {error}")
        })?;
        if !output.success() {
            return Err(format!(
                "`{command}` failed{}: {}",
                status_suffix(output.code),
                describe_streams(&output)
            ));
        }
        Ok(output.stdout)
    }

    fn ensure_short_tag(&self, short_ref: &str) -> Result<(), String> {
        let listed = self.list_images()?;
        let stored_ref = listed
            .lines()
            .map(str::trim)
            .find(|line| {
                !line.is_empty()
                    && (*line == short_ref || line.ends_with(&format!("/{short_ref}")))
            })
            .map(str::to_string)
            .ok_or_else(|| {
                format!(
                    "container image import did not produce an image matching {short_ref}; `ctr images ls -q` output: {}",
                    display_list(&listed)
                )
            })?;
        if stored_ref == short_ref {
            return Ok(());
        }
        self.tag_image(&stored_ref, short_ref)?;
        let verified = self.list_images()?;
        if !verified.lines().map(str::trim).any(|line| line == short_ref) {
            return Err(format!(
                "container image short tag {short_ref} was not visible after tagging {stored_ref}; `ctr images ls -q` output: {}",
                display_list(&verified)
            ));
        }
        Ok(())
    }

    fn tag_image(&self, source: &str, target: &str) -> Result<(), String> {
        let local_args = vec![
            "images".to_string(),
            "tag".to_string(),
            "--local".to_string(),
            "--skip-reference-check".to_string(),
            "--force".to_string(),
            source.to_string(),
            target.to_string(),
        ];
        let local_command = format!("{} {}", self.ctr.display(), local_args.join(" "));
        let local = run_bounded(&self.ctr, &local_args, TAG_TIMEOUT).map_err(|error| {
            format!("tag container image {source} as {target} failed: `{local_command}`: {error}")
        })?;
        if local.success() {
            return Ok(());
        }
        let fallback_args = vec![
            "images".to_string(),
            "tag".to_string(),
            "--force".to_string(),
            source.to_string(),
            target.to_string(),
        ];
        let fallback_command = format!("{} {}", self.ctr.display(), fallback_args.join(" "));
        let fallback = run_bounded(&self.ctr, &fallback_args, TAG_TIMEOUT).map_err(|error| {
            format!("tag container image {source} as {target} failed: `{fallback_command}`: {error}")
        })?;
        if !fallback.success() {
            return Err(format!(
                "tag container image {source} as {target} failed: `{local_command}` failed{}: {}; fallback `{fallback_command}` failed{}: {}",
                status_suffix(local.code),
                describe_streams(&local),
                status_suffix(fallback.code),
                describe_streams(&fallback)
            ));
        }
        Ok(())
    }
}

fn display_list(list: &str) -> &str {
    let trimmed = list.trim();
    if trimmed.is_empty() {
        "<empty>"
    } else {
        trimmed
    }
}
