use std::fs::{self, Metadata, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

pub(crate) fn chown_root_if_root(path: &Path) -> Result<(), String> {
    if is_root() {
        std::os::unix::fs::chown(path, Some(0), Some(0))
            .map_err(|error| format!("chown root:root {}: {error}", path.display()))?;
    }
    Ok(())
}

pub(crate) fn require_regular_nonempty(path: &Path, label: &str) -> Result<Metadata, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!("missing {label}: {}", path.display())
        } else {
            format!("inspect {label} {}: {error}", path.display())
        }
    })?;
    if !metadata.file_type().is_file() {
        return Err(format!("{label} {} is not a regular file", path.display()));
    }
    if metadata.len() == 0 {
        return Err(format!("{label} {} is empty", path.display()));
    }
    Ok(metadata)
}

pub(crate) fn read_limited_regular(
    path: &Path,
    label: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    let metadata = require_regular_nonempty(path, label)?;
    if metadata.len() > max_bytes {
        return Err(format!(
            "{label} {} is {} bytes, exceeding the {max_bytes}-byte limit",
            path.display(),
            metadata.len()
        ));
    }
    let data = fs::read(path).map_err(|error| format!("read {label} {}: {error}", path.display()))?;
    if data.len() as u64 > max_bytes {
        return Err(format!(
            "{label} {} exceeded the {max_bytes}-byte limit while reading",
            path.display()
        ));
    }
    Ok(data)
}

pub(crate) fn ensure_dir(path: &Path, mode: u32) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
                return Err(format!(
                    "directory path {} is not a real directory",
                    path.display()
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(mode);
            builder
                .create(path)
                .map_err(|error| format!("create directory {}: {error}", path.display()))?;
        }
        Err(error) => {
            return Err(format!(
                "inspect directory {}: {error}",
                path.display()
            ));
        }
    }
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|error| format!("chmod directory {}: {error}", path.display()))?;
    chown_root_if_root(path)?;
    Ok(())
}

pub(crate) fn unique_sibling(path: &Path, suffix: &str) -> Result<PathBuf, String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .ok_or_else(|| format!("path {} has no file name", path.display()))?
        .to_string_lossy();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let parent = path
        .parent()
        .ok_or_else(|| format!("path {} has no parent directory", path.display()))?;
    Ok(parent.join(format!(
        ".{name}.{suffix}.{}-{nanos}-{counter}",
        std::process::id()
    )))
}

pub(crate) fn atomic_write(path: &Path, data: &[u8], mode: u32) -> Result<(), String> {
    let temp = unique_sibling(path, "tmp")?;
    let write_result = (|| -> Result<(), String> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|error| format!("create temporary file {}: {error}", temp.display()))?;
        file.write_all(data)
            .map_err(|error| format!("write temporary file {}: {error}", temp.display()))?;
        file.sync_all()
            .map_err(|error| format!("sync temporary file {}: {error}", temp.display()))?;
        drop(file);
        fs::set_permissions(&temp, fs::Permissions::from_mode(mode))
            .map_err(|error| format!("chmod temporary file {}: {error}", temp.display()))?;
        chown_root_if_root(&temp)?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!(
            "replace {} with staged file: {error}",
            path.display()
        ));
    }
    Ok(())
}

pub(crate) fn normalize_private_file(path: &Path, mode: u32) -> Result<(), String> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|error| format!("chmod {}: {error}", path.display()))?;
    chown_root_if_root(path)
}

pub(crate) fn redact_all(text: &str, secrets: &[&str]) -> String {
    let mut redacted = text.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            redacted = redacted.replace(secret, "[REDACTED]");
        }
    }
    redacted
}
