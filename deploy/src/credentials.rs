use crate::fsutil::{
    chown_root_if_root, ensure_dir, normalize_private_file, unique_sibling, redact_all,
};
use crate::process::{describe_streams, run_bounded, status_suffix};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const CREDENTIAL_NAME: &str = "hue-lights-mcp-env";
pub const APPLICATION_KEY_ENV: &str = "HUE_APPLICATION_KEY";
pub const CERT_SHA256_ENV: &str = "HUE_BRIDGE_CERT_SHA256";
pub const CREDENTIAL_FILE_NAME: &str = "hue-lights-mcp.env.cred";
const MAX_APPLICATION_KEY_LEN: usize = 256;
const MAX_CREDENTIAL_BYTES: u64 = 1024 * 1024;
const ENCRYPT_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) enum CredentialPlan {
    Write {
        application_key: String,
        cert_sha256: String,
    },
    Preserve,
}

impl CredentialPlan {
    pub(crate) fn updated(&self) -> bool {
        matches!(self, Self::Write { .. })
    }
}

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn validate_application_key(value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > MAX_APPLICATION_KEY_LEN
        || !value.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
    {
        return Err(
            "HUE_APPLICATION_KEY must be 1 to 256 visible ASCII characters".to_string(),
        );
    }
    Ok(())
}

fn validate_cert_sha256(value: &str) -> Result<(), String> {
    let valid = value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !valid {
        return Err(
            "HUE_BRIDGE_CERT_SHA256 must be 64 lowercase hex characters".to_string(),
        );
    }
    Ok(())
}

fn supplied<F>(env: &F, key: &str) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    env(key).filter(|value| !value.is_empty())
}

fn validate_existing(credential_file: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(credential_file).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!(
                "missing encrypted credential {}: set {APPLICATION_KEY_ENV} and {CERT_SHA256_ENV} to create it",
                credential_file.display()
            )
        } else {
            format!(
                "inspect encrypted credential {}: {error}",
                credential_file.display()
            )
        }
    })?;
    if !metadata.file_type().is_file() {
        return Err(format!(
            "encrypted credential {} is not a regular file",
            credential_file.display()
        ));
    }
    if metadata.len() == 0 {
        return Err(format!(
            "encrypted credential {} is empty",
            credential_file.display()
        ));
    }
    if metadata.len() > MAX_CREDENTIAL_BYTES {
        return Err(format!(
            "encrypted credential {} is {} bytes, exceeding the {MAX_CREDENTIAL_BYTES}-byte limit",
            credential_file.display(),
            metadata.len()
        ));
    }
    Ok(())
}

pub(crate) fn plan_credential<F>(
    credential_file: &Path,
    env: &F,
) -> Result<CredentialPlan, String>
where
    F: Fn(&str) -> Option<String>,
{
    let application_key = supplied(env, APPLICATION_KEY_ENV);
    let cert_sha256 = supplied(env, CERT_SHA256_ENV);
    match (application_key, cert_sha256) {
        (Some(application_key), Some(cert_sha256)) => {
            validate_application_key(&application_key)?;
            validate_cert_sha256(&cert_sha256)?;
            Ok(CredentialPlan::Write {
                application_key,
                cert_sha256,
            })
        }
        (None, None) => {
            validate_existing(credential_file)?;
            Ok(CredentialPlan::Preserve)
        }
        _ => Err(format!(
            "{APPLICATION_KEY_ENV} and {CERT_SHA256_ENV} must both be set to update the encrypted credential, or both unset to keep the existing credential"
        )),
    }
}

fn create_plaintext_temp(parent: &Path, plan: &CredentialPlan) -> Result<TempFile, String> {
    let CredentialPlan::Write {
        application_key,
        cert_sha256,
    } = plan
    else {
        return Err("no credential write requested".to_string());
    };
    let temp = TempFile::new(unique_sibling(
        &parent.join(CREDENTIAL_FILE_NAME),
        "plaintext",
    )?);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(temp.path())
        .map_err(|error| {
            format!(
                "create plaintext credential temp {}: {error}",
                temp.path().display()
            )
        })?;
    writeln!(file, "{APPLICATION_KEY_ENV}={application_key}")
        .and_then(|()| writeln!(file, "{CERT_SHA256_ENV}={cert_sha256}"))
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("write plaintext credential temp: {error}"))?;
    drop(file);
    Ok(temp)
}

fn encrypt_credential(
    plan: &CredentialPlan,
    credential_file: &Path,
    systemd_creds: &Path,
) -> Result<(), String> {
    let parent = credential_file.parent().ok_or_else(|| {
        format!(
            "credential file {} has no parent directory",
            credential_file.display()
        )
    })?;
    ensure_dir(parent, 0o700)?;
    let input = create_plaintext_temp(parent, plan)?;
    let output = TempFile::new(unique_sibling(credential_file, "cred")?);
    let args = vec![
        "encrypt".to_string(),
        "--with-key=host".to_string(),
        format!("--name={CREDENTIAL_NAME}"),
        input.path().display().to_string(),
        output.path().display().to_string(),
    ];
    let command = format!("{} {}", systemd_creds.display(), args.join(" "));
    let result = run_bounded(systemd_creds, &args, ENCRYPT_TIMEOUT).map_err(|error| {
        if error.contains("spawn") {
            format!(
                "systemd-creds executable {} is unavailable: {error}; install systemd or pass --systemd-creds <PATH>",
                systemd_creds.display()
            )
        } else {
            format!("run `{command}`: {error}")
        }
    })?;
    drop(input);
    let secrets: Vec<&str> = match plan {
        CredentialPlan::Write {
            application_key,
            cert_sha256,
        } => vec![application_key.as_str(), cert_sha256.as_str()],
        CredentialPlan::Preserve => Vec::new(),
    };
    if !result.success() {
        return Err(format!(
            "systemd-creds encrypt failed: `{command}` failed{}: {}; ensure host credential keys are available with systemd-creds setup or --with-key=host support",
            status_suffix(result.code),
            redact_all(&describe_streams(&result), &secrets)
        ));
    }
    let metadata = fs::symlink_metadata(output.path()).map_err(|error| {
        format!(
            "inspect encrypted credential output {}: {error}",
            output.path().display()
        )
    })?;
    if !metadata.file_type().is_file() {
        return Err(format!(
            "systemd-creds output {} is not a regular file",
            output.path().display()
        ));
    }
    if metadata.len() == 0 || metadata.len() > MAX_CREDENTIAL_BYTES {
        return Err(format!(
            "systemd-creds output {} is {} bytes, expected 1 to {MAX_CREDENTIAL_BYTES} bytes",
            output.path().display(),
            metadata.len()
        ));
    }
    normalize_private_file(output.path(), 0o600)?;
    if let Err(error) = fs::rename(output.path(), credential_file) {
        return Err(format!(
            "install encrypted credential {}: {error}",
            credential_file.display()
        ));
    }
    Ok(())
}

pub(crate) fn apply_credential(
    plan: &CredentialPlan,
    credential_file: &Path,
    systemd_creds: &Path,
) -> Result<(), String> {
    match plan {
        CredentialPlan::Preserve => {
            validate_existing(credential_file)?;
            let parent = credential_file.parent().ok_or_else(|| {
                format!(
                    "credential file {} has no parent directory",
                    credential_file.display()
                )
            })?;
            ensure_dir(parent, 0o700)?;
            normalize_private_file(credential_file, 0o600)?;
            chown_root_if_root(parent)?;
            Ok(())
        }
        CredentialPlan::Write { .. } => encrypt_credential(plan, credential_file, systemd_creds),
    }
}
