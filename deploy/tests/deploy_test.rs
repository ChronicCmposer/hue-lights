use hue_lights_mcp_deploy::{
    APPLICATION_KEY_ENV, CERT_SHA256_ENV, Command as CliCommand, DeployConfig, GUIDANCE,
    IMAGE_ARCHIVE, IMAGE_REF, parse_args, run_deploy,
};
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicU64, Ordering};

const APP_KEY: &str = "test-application-key-0123456789abcdef";
const CERT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const PLUGIN: &str = "console.log(\"hue-lights-mcp\");\n";
const UNIT: &str = "[Unit]\nDescription=test\nLoadCredentialEncrypted=hue-lights-mcp-env:/etc/hue-lights-mcp/credentials/hue-lights-mcp.env.cred\n";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "hue-lights-mcp-deploy-{label}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct Fixture {
    temp: TempDir,
    root: PathBuf,
    var_lib: PathBuf,
    etc_root: PathBuf,
    bin: PathBuf,
    log: PathBuf,
    capture: PathBuf,
    marker: PathBuf,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let temp = TempDir::new(label);
        let root = temp.path().join("deployment");
        let var_lib = temp.path().join("var");
        let etc_root = temp.path().join("etc");
        let bin = temp.path().join("bin");
        let log = temp.path().join("invocations.log");
        let capture = temp.path().join("captured-plaintext");
        let marker = temp.path().join("marker");
        fs::create_dir_all(root.join("plugins/hue-lights-mcp")).expect("plugin source dir");
        fs::create_dir_all(root.join("systemd")).expect("unit source dir");
        fs::create_dir_all(&bin).expect("bin dir");
        fs::write(root.join("plugins/hue-lights-mcp/index.js"), PLUGIN).expect("plugin");
        fs::write(root.join("systemd/hue-lights-mcp.service"), UNIT).expect("unit");
        fs::write(root.join(IMAGE_ARCHIVE), b"fake-container-archive").expect("image archive");
        fs::write(
            root.join("BUILD-INFO.txt"),
            "GIT_TAG=v0.0.0\nGIT_COMMIT=0000000000000000000000000000000000000000\n",
        )
        .expect("build info");
        Self {
            temp,
            root,
            var_lib,
            etc_root,
            bin,
            log,
            capture,
            marker,
        }
    }

    fn config(&self, ctr: &Path, creds: &Path) -> DeployConfig {
        DeployConfig::new(&self.root)
            .with_var_lib(&self.var_lib)
            .with_etc_root(&self.etc_root)
            .with_ctr(ctr)
            .with_systemd_creds(creds)
    }

    fn write_script(&self, name: &str, body: String) -> PathBuf {
        let path = self.bin.join(name);
        fs::write(&path, body).expect("write script");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod script");
        path
    }

    fn success_ctr(&self) -> PathBuf {
        self.write_script(
            "ctr",
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$1 $2\" in\n  \"images import\") exit 0 ;;\n  \"images ls\") printf '%s\\n' '{}'; exit 0 ;;\n  *) exit 1 ;;\nesac\n",
                self.log.display(),
                IMAGE_REF
            ),
        )
    }

    fn success_creds(&self) -> PathBuf {
        self.write_script(
            "systemd-creds",
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" != encrypt ]; then exit 1; fi\n{{ IFS= read -r first; IFS= read -r second; printf '%s\\n%s\\n' \"$first\" \"$second\" > '{}'; }} < \"$4\"\nprintf 'ENCRYPTED-CREDENTIAL\\n' > \"$5\"\nexit 0\n",
                self.log.display(),
                self.capture.display()
            ),
        )
    }

    fn not_invoked_script(&self, name: &str) -> PathBuf {
        self.write_script(
            name,
            format!(
                "#!/bin/sh\n: > '{}'\nexit 99\n",
                self.marker.display()
            ),
        )
    }

    fn credential_file(&self) -> PathBuf {
        self.etc_root
            .join("hue-lights-mcp/credentials/hue-lights-mcp.env.cred")
    }

    fn plugin_file(&self) -> PathBuf {
        self.var_lib.join("opencode/plugins/hue-lights-mcp/index.js")
    }

    fn unit_file(&self) -> PathBuf {
        self.etc_root.join("systemd/system/hue-lights-mcp.service")
    }
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn env_map(entries: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = entries
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect();
    move |name| map.get(name).cloned()
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777
}

fn uid(path: &Path) -> u32 {
    fs::symlink_metadata(path).expect("metadata").uid()
}

fn root() -> bool {
    uid(Path::new("/proc/self")) == 0
}

fn lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .expect("read log")
        .lines()
        .map(str::to_owned)
        .collect()
}

fn binary_path() -> PathBuf {
    PathBuf::from(std::env::var("DEPLOY_BIN").expect("DEPLOY_BIN environment variable"))
}

#[test]
fn parse_args_defaults_and_overrides() {
    let CliCommand::Run(config) = parse_args(
        &args(&[
            "--root",
            "/opt/hue",
            "--var-lib",
            "/tmp/var",
            "--etc-root",
            "/tmp/etc",
            "--ctr",
            "/bin/ctr",
            "--systemd-creds",
            "/bin/creds",
        ]),
        None,
    )
    .expect("explicit args") else {
        panic!("expected run command");
    };
    assert_eq!(config.deployment_root(), Path::new("/opt/hue"));
    assert_eq!(
        config.plugin_file(),
        PathBuf::from("/tmp/var/opencode/plugins/hue-lights-mcp/index.js")
    );
    assert_eq!(
        config.unit_file(),
        PathBuf::from("/tmp/etc/systemd/system/hue-lights-mcp.service")
    );
    assert_eq!(
        config.credential_file(),
        PathBuf::from("/tmp/etc/hue-lights-mcp/credentials/hue-lights-mcp.env.cred")
    );
    assert_eq!(config.state_dir(), PathBuf::from("/tmp/var/hue-lights-mcp/state"));
    assert_eq!(config.data_dir(), PathBuf::from("/tmp/var/hue-lights-mcp/data"));
    assert_eq!(config.ctr(), Path::new("/bin/ctr"));
    assert_eq!(config.systemd_creds(), Path::new("/bin/creds"));

    let CliCommand::Run(defaults) = parse_args(
        &args(&[]),
        Some(PathBuf::from("/srv/extracted")),
    )
    .expect("default root") else {
        panic!("expected run command");
    };
    assert_eq!(defaults.deployment_root(), Path::new("/srv/extracted"));
    assert_eq!(defaults.var_lib(), Path::new("/var/lib"));
    assert_eq!(defaults.etc_root(), Path::new("/etc"));
    assert_eq!(defaults.ctr(), Path::new("/usr/bin/ctr"));
    assert_eq!(defaults.systemd_creds(), Path::new("/usr/bin/systemd-creds"));

    assert_eq!(
        parse_args(&args(&["--help", "--unknown"]), None),
        Ok(CliCommand::Help)
    );
    assert!(parse_args(&args(&[]), None).is_err());
    let help = hue_lights_mcp_deploy::help_text();
    assert!(help.contains("--root"));
    assert!(help.contains("--systemd-creds"));
    assert!(help.contains(APPLICATION_KEY_ENV));
    assert!(help.contains(CERT_SHA256_ENV));
}

#[test]
fn parse_args_rejects_invalid_values() {
    for invalid in [
        args(&["--root"]),
        args(&["--root", "one", "--root", "two"]),
        args(&["--var-lib"]),
        args(&["--etc-root"]),
        args(&["--ctr"]),
        args(&["--systemd-creds"]),
        args(&["--unknown"]),
        args(&["positional"]),
    ] {
        assert!(parse_args(&invalid, Some(PathBuf::from("/root"))).is_err(), "{invalid:?}");
    }
}

#[test]
fn deploy_stages_files_directories_and_credentials() {
    let fixture = Fixture::new("success");
    let ctr = fixture.success_ctr();
    let creds = fixture.success_creds();
    let config = fixture.config(&ctr, &creds);
    let env = env_map(&[
        (APPLICATION_KEY_ENV, APP_KEY),
        (CERT_SHA256_ENV, CERT),
    ]);
    let outcome = run_deploy(&config, &env).expect("deploy succeeds");
    assert!(outcome.credential_updated());
    assert_eq!(outcome.guidance(), GUIDANCE);

    assert_eq!(fs::read_to_string(fixture.plugin_file()).unwrap(), PLUGIN);
    assert_eq!(mode(&fixture.plugin_file()), 0o644);
    assert_eq!(mode(&config.plugin_dir()), 0o755);
    assert_eq!(fs::read_to_string(fixture.unit_file()).unwrap(), UNIT);
    assert_eq!(mode(&fixture.unit_file()), 0o644);
    assert_eq!(mode(&config.unit_dir()), 0o755);
    assert_eq!(mode(&config.state_dir()), 0o700);
    assert_eq!(mode(&config.data_dir()), 0o700);
    if root() {
        assert_eq!(uid(&fixture.plugin_file()), 0);
        assert_eq!(uid(&fixture.unit_file()), 0);
        assert_eq!(uid(&config.state_dir()), 0);
        assert_eq!(uid(&config.data_dir()), 0);
    }

    let credential = fixture.credential_file();
    assert_eq!(fs::read(&credential).unwrap(), b"ENCRYPTED-CREDENTIAL\n");
    assert_eq!(mode(&credential), 0o600);
    assert_eq!(mode(&config.credential_dir()), 0o700);
    if root() {
        assert_eq!(uid(&credential), 0);
        assert_eq!(uid(&config.credential_dir()), 0);
    }
    assert_eq!(
        fs::read_to_string(&fixture.capture).unwrap(),
        format!("{APPLICATION_KEY_ENV}={APP_KEY}\n{CERT_SHA256_ENV}={CERT}\n")
    );
    assert!(!fs::read(&credential)
        .unwrap()
        .windows(APP_KEY.len())
        .any(|window| window == APP_KEY.as_bytes()));
    let credential_entries: Vec<String> = fs::read_dir(config.credential_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(credential_entries, vec!["hue-lights-mcp.env.cred".to_string()]);

    let invocations = lines(&fixture.log);
    assert_eq!(invocations.len(), 3, "{invocations:?}");
    assert_eq!(
        invocations[0],
        format!("images import {}", fixture.root.join(IMAGE_ARCHIVE).display())
    );
    assert_eq!(invocations[1], "images ls -q");
    assert!(invocations[2].starts_with("encrypt --with-key=host --name=hue-lights-mcp-env "));
    assert!(invocations[2].contains("hue-lights-mcp.env.cred"));
}

#[test]
fn deploy_preserves_existing_valid_credential_without_systemd_creds() {
    let fixture = Fixture::new("preserve");
    let ctr = fixture.success_ctr();
    let creds = fixture.not_invoked_script("systemd-creds");
    let config = fixture.config(&ctr, &creds);
    let credential = fixture.credential_file();
    fs::create_dir_all(credential.parent().unwrap()).unwrap();
    fs::write(&credential, b"existing-ciphertext").unwrap();
    fs::set_permissions(&credential, fs::Permissions::from_mode(0o644)).unwrap();
    let outcome = run_deploy(&config, &env_map(&[])).expect("preserve succeeds");
    assert!(!outcome.credential_updated());
    assert_eq!(fs::read(&credential).unwrap(), b"existing-ciphertext");
    assert_eq!(mode(&credential), 0o600);
    assert_eq!(mode(&config.credential_dir()), 0o700);
    assert!(!fixture.marker.exists());
    assert!(!lines(&fixture.log).iter().any(|line| line.starts_with("encrypt")));
}

#[test]
fn deploy_fails_closed_for_missing_partial_or_invalid_credentials() {
    let cases: Vec<(&str, Vec<(&str, &str)>, fn(&Fixture), &str)> = vec![
        ("missing", vec![], |_| {}, "set HUE_APPLICATION_KEY and HUE_BRIDGE_CERT_SHA256"),
        (
            "partial",
            vec![(APPLICATION_KEY_ENV, APP_KEY)],
            |fixture| {
                fs::create_dir_all(fixture.credential_file().parent().unwrap()).unwrap();
                fs::write(fixture.credential_file(), b"existing").unwrap();
            },
            "must both be set",
        ),
        (
            "invalid-key",
            vec![(APPLICATION_KEY_ENV, "bad key"), (CERT_SHA256_ENV, CERT)],
            |_| {},
            "HUE_APPLICATION_KEY must be 1 to 256 visible ASCII characters",
        ),
        (
            "invalid-cert",
            vec![(APPLICATION_KEY_ENV, APP_KEY), (CERT_SHA256_ENV, "ABC")],
            |_| {},
            "HUE_BRIDGE_CERT_SHA256 must be 64 lowercase hex characters",
        ),
        (
            "empty-existing",
            vec![],
            |fixture| {
                fs::create_dir_all(fixture.credential_file().parent().unwrap()).unwrap();
                fs::write(fixture.credential_file(), b"").unwrap();
            },
            "is empty",
        ),
        (
            "directory-existing",
            vec![],
            |fixture| {
                fs::create_dir_all(fixture.credential_file()).unwrap();
            },
            "is not a regular file",
        ),
        (
            "symlink-existing",
            vec![],
            |fixture| {
                fs::create_dir_all(fixture.credential_file().parent().unwrap()).unwrap();
                let target = fixture.temp.path().join("outside-credential");
                fs::write(&target, b"outside").unwrap();
                symlink(&target, fixture.credential_file()).unwrap();
            },
            "is not a regular file",
        ),
    ];
    for (label, env_entries, setup, expected) in cases {
        let fixture = Fixture::new(label);
        let ctr = fixture.success_ctr();
        let creds = fixture.success_creds();
        setup(&fixture);
        let config = fixture.config(&ctr, &creds);
        let error = run_deploy(&config, &env_map(&env_entries)).expect_err(label);
        assert!(error.contains(expected), "{label}: {error}");
        assert!(!error.contains(APP_KEY), "{label}: {error}");
        assert!(!error.contains(CERT), "{label}: {error}");
        assert!(!fixture.plugin_file().exists(), "{label}: staged before validation");
        assert!(!fixture.log.exists(), "{label}: invoked command before validation");
    }
}

#[test]
fn deploy_redacts_secret_values_on_systemd_creds_failure_and_cleans_temp_files() {
    let fixture = Fixture::new("redact");
    let ctr = fixture.success_ctr();
    let creds = fixture.write_script(
        "systemd-creds",
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n{{ IFS= read -r first; IFS= read -r second; printf '%s\\n%s\\n' \"$first\" \"$second\" >&2; }} < \"$4\"\nexit 1\n",
            fixture.log.display()
        ),
    );
    let config = fixture.config(&ctr, &creds);
    let env = env_map(&[
        (APPLICATION_KEY_ENV, APP_KEY),
        (CERT_SHA256_ENV, CERT),
    ]);
    let error = run_deploy(&config, &env).expect_err("systemd-creds failure");
    assert!(error.contains("[REDACTED]"), "{error}");
    assert!(!error.contains(APP_KEY), "{error}");
    assert!(!error.contains(CERT), "{error}");
    assert!(error.contains("systemd-creds encrypt failed"), "{error}");
    assert!(!fixture.credential_file().exists());
    let entries: Vec<String> = fs::read_dir(config.credential_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(entries.is_empty(), "{entries:?}");
}

#[test]
fn image_import_tags_long_reference_with_local_then_fallback_flags() {
    let fixture = Fixture::new("tagfallback");
    let ctr = fixture.write_script(
        "ctr",
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\ncase \"$1 $2\" in\n  \"images import\") exit 0 ;;\n  \"images ls\")\n    if [ -f '{marker}' ]; then printf '%s\\n' 'docker.io/library/{image}' '{image}'; else printf '%s\\n' 'docker.io/library/{image}'; fi\n    exit 0 ;;\n  \"images tag\")\n    case \"$*\" in\n      *--local*) printf '%s\\n' 'local tag unsupported' >&2; exit 42 ;;\n      *) : > '{marker}'; exit 0 ;;\n    esac ;;\n  *) exit 1 ;;\nesac\n",
            log = fixture.log.display(),
            marker = fixture.marker.display(),
            image = IMAGE_REF
        ),
    );
    let creds = fixture.success_creds();
    let config = fixture.config(&ctr, &creds);
    let env = env_map(&[
        (APPLICATION_KEY_ENV, APP_KEY),
        (CERT_SHA256_ENV, CERT),
    ]);
    run_deploy(&config, &env).expect("tag fallback succeeds");
    assert!(fixture.marker.exists());
    let invoked = lines(&fixture.log);
    let expected_prefix = format!(
        "images import {}",
        fixture.root.join(IMAGE_ARCHIVE).display()
    );
    assert_eq!(invoked[0], expected_prefix);
    assert_eq!(invoked[1], "images ls -q");
    assert_eq!(
        invoked[2],
        format!(
            "images tag --local --skip-reference-check --force docker.io/library/{IMAGE_REF} {IMAGE_REF}"
        )
    );
    assert_eq!(
        invoked[3],
        format!("images tag --force docker.io/library/{IMAGE_REF} {IMAGE_REF}")
    );
    assert_eq!(invoked[4], "images ls -q");
}

#[test]
fn deploy_validates_every_required_source_before_running_commands() {
    let missing_cases = [
        ("plugin", "plugins/hue-lights-mcp/index.js", "plugin bundle"),
        ("unit", "systemd/hue-lights-mcp.service", "systemd unit"),
        ("archive", IMAGE_ARCHIVE, "container image archive"),
        ("build-info", "BUILD-INFO.txt", "build info"),
    ];
    for (label, relative, expected) in missing_cases {
        let fixture = Fixture::new(label);
        fs::remove_file(fixture.root.join(relative)).unwrap();
        let ctr = fixture.success_ctr();
        let creds = fixture.success_creds();
        let config = fixture.config(&ctr, &creds);
        let env = env_map(&[
            (APPLICATION_KEY_ENV, APP_KEY),
            (CERT_SHA256_ENV, CERT),
        ]);
        let error = run_deploy(&config, &env).expect_err(label);
        assert!(error.contains(expected), "{label}: {error}");
        assert!(!fixture.log.exists(), "{label}");
        assert!(!fixture.plugin_file().exists(), "{label}");
    }
    let fixture = Fixture::new("empty-plugin");
    fs::write(fixture.root.join("plugins/hue-lights-mcp/index.js"), b"").unwrap();
    let ctr = fixture.success_ctr();
    let creds = fixture.success_creds();
    let config = fixture.config(&ctr, &creds);
    let error = run_deploy(
        &config,
        &env_map(&[
            (APPLICATION_KEY_ENV, APP_KEY),
            (CERT_SHA256_ENV, CERT),
        ]),
    )
    .expect_err("empty plugin");
    assert!(error.contains("plugin bundle") && error.contains("empty"), "{error}");
}

#[test]
fn binary_prints_exact_guidance_without_opencode_restart_or_systemctl_invocation() {
    let fixture = Fixture::new("binary");
    let ctr = fixture.success_ctr();
    let creds = fixture.success_creds();
    let fake_systemctl = fixture.not_invoked_script("systemctl");
    let systemctl_marker = fixture.temp.path().join("marker");
    assert!(!systemctl_marker.exists());
    let output = ProcessCommand::new(binary_path())
        .args([
            "--root",
            fixture.root.to_str().unwrap(),
            "--var-lib",
            fixture.var_lib.to_str().unwrap(),
            "--etc-root",
            fixture.etc_root.to_str().unwrap(),
            "--ctr",
            ctr.to_str().unwrap(),
            "--systemd-creds",
            creds.to_str().unwrap(),
        ])
        .env_clear()
        .env("PATH", fixture.bin.as_os_str())
        .env(APPLICATION_KEY_ENV, APP_KEY)
        .env(CERT_SHA256_ENV, CERT)
        .output()
        .expect("run deploy binary");
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), GUIDANCE);
    assert!(output.stderr.is_empty(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(!systemctl_marker.exists(), "systemctl was invoked via {}", fake_systemctl.display());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.to_lowercase().contains("opencode"));
    assert!(stdout.contains("systemctl enable hue-lights-mcp.service"));
    assert!(stdout.contains("systemctl restart hue-lights-mcp.service"));
    assert!(fixture.plugin_file().exists());
    assert!(fixture.unit_file().exists());
    assert!(fixture.credential_file().exists());
}
