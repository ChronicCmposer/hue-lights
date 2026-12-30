use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{Shutdown as SocketShutdown, TcpListener, TcpStream};
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hue_scheduler::{
    AddJobOutcome, Baseline, JobOptions, NewJob, SchedulerStore,
    TargetKind as SchedulerTargetKind, TargetResult, TargetResultStatus, TargetSpec,
    TargetWriteSpec, TerminalResult, TerminalStatus, Trigger, WriteSpec, format_utc_ms,
    notification_id_for_job,
};
use libhue::{BridgeEndpoint, LightState};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener as TokioTcpListener, TcpStream as TokioTcpStream};
use tokio_rustls::TlsAcceptor;

const SERVER_CERT_DER: &[u8] = include_bytes!("fixtures/tls/localhost-cert.der");
const SERVER_KEY_PKCS8_DER: &[u8] = include_bytes!("fixtures/tls/localhost-key.pkcs8.der");
const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";
const MODEL_TOKEN: &str = "e2e-model-token-value";
const SYSTEM_PROMPT: &str = "E2E_SYSTEM_PROMPT";

const NEW_SCHEDULING_TOOL_NAMES: [&str; 19] = [
    "hue_list_smart_scenes",
    "hue_get_smart_scene",
    "hue_create_smart_scene",
    "hue_update_smart_scene",
    "hue_delete_smart_scene",
    "hue_list_behavior_scripts",
    "hue_get_behavior_script",
    "hue_list_behavior_instances",
    "hue_get_behavior_instance",
    "hue_create_behavior_instance",
    "hue_update_behavior_instance",
    "hue_delete_behavior_instance",
    "hue_create_scene",
    "hue_delete_scene",
    "hue_list_resources",
    "hue_get_resource",
    "hue_set_at",
    "hue_list_scheduled",
    "hue_cancel_scheduled",
];

fn assert_model_tool_definitions(tools: &[Value]) {
    assert_eq!(tools.len(), 35);
    let find = |name: &str| -> &Value {
        tools
            .iter()
            .find(|tool| tool["function"]["name"] == name)
            .unwrap_or_else(|| panic!("missing tool definition {name}"))
    };
    for name in NEW_SCHEDULING_TOOL_NAMES {
        find(name);
    }
    for name in [
        "hue_create_group",
        "hue_update_group",
        "hue_delete_group",
        "hue_set_group_members",
    ] {
        find(name);
    }
    assert_eq!(
        find("hue_create_group")["function"]["description"],
        json!("Create a Hue room or zone with metadata (name and archetype required, optional appdata and image) and optional initial members; rooms accept lights and devices and zones accept lights only; confirms the new group through events or a live read.")
    );
    assert_eq!(
        find("hue_update_group")["function"]["description"],
        json!("Update metadata on a Hue room or zone selected by id or name; metadata is required and sets at least one of name, archetype, appdata, or image; children are never changed.")
    );
    assert_eq!(
        find("hue_delete_group")["function"]["description"],
        json!("Delete a Hue room or zone selected by id or name and confirm the removal through events or a live read; scenes, smart scenes, or behavior instances referencing the group require force true; deleting a non-empty group detaches its members and reports them.")
    );
    assert_eq!(
        find("hue_set_group_members")["function"]["description"],
        json!("Add or remove members on one or more Hue rooms or zones selected by id or name; rooms accept lights and devices and zones accept lights only, room lights map to their owning device, allow_empty and allow_room_reassign default to false, and targets whose membership already matches return unchanged/no_change without a write; confirms each write through events or a live read.")
    );
    let create_parameters = &find("hue_create_group")["function"]["parameters"];
    assert_eq!(create_parameters["additionalProperties"], json!(false));
    assert_eq!(create_parameters["required"], json!(["kind", "metadata"]));
    assert_eq!(
        create_parameters["properties"]["kind"]["enum"],
        json!(["room", "zone"])
    );
    assert_eq!(
        create_parameters["properties"]["metadata"]["required"],
        json!(["name", "archetype"])
    );
    let update_parameters = &find("hue_update_group")["function"]["parameters"];
    assert_eq!(update_parameters["additionalProperties"], json!(false));
    assert_eq!(update_parameters["required"], json!(["group", "metadata"]));
    assert_eq!(
        update_parameters["properties"]["metadata"]["minProperties"],
        json!(1)
    );
    let delete_parameters = &find("hue_delete_group")["function"]["parameters"];
    assert_eq!(delete_parameters["required"], json!(["group"]));
    assert_eq!(
        delete_parameters["properties"]["force"]["type"],
        json!("boolean")
    );
    let members_parameters = &find("hue_set_group_members")["function"]["parameters"];
    assert_eq!(members_parameters["required"], json!(["targets"]));
    let targets = &members_parameters["properties"]["targets"];
    assert_eq!(targets["minItems"], json!(1));
    assert_eq!(targets["maxItems"], json!(32));
    assert_eq!(targets["items"]["required"], json!(["group"]));
    assert_eq!(
        find("hue_list_smart_scenes")["function"]["description"],
        json!("List Hue smart scenes as compact rows (id, name, group_id, state, transition_duration, active_timeslot); set detail true for full smart scene resources including week_timeslots; optional ids filter; fresh/max_age_ms force or bound a live read.")
    );
    assert_eq!(
        find("hue_list_resources")["function"]["description"],
        json!("List read-only diagnostic Hue resources of an allowed type (device, zigbee_connectivity, zigbee_device_discovery, device_power, device_software_update) as compact rows (id, type, name, owner_id); set detail true for full resources; optional ids filter; fresh/max_age_ms force or bound a live read.")
    );
    assert_eq!(
        find("hue_create_smart_scene")["function"]["description"],
        json!("Create a Hue smart scene schedule with validated room or zone group, week_timeslots, optional capped transition_duration, and optional recall action. Confirms the new smart scene through events or a live read.")
    );
    assert_eq!(
        find("hue_create_behavior_instance")["function"]["description"],
        json!("Create a Hue behavior instance for a behavior script; configuration is validated against the script configuration schema when usable and otherwise left to the bridge.")
    );
    assert_eq!(
        find("hue_create_scene")["function"]["description"],
        json!("Create a Hue scene for a room or zone with light actions, optional speed, and optional auto_dynamic. Confirms the new scene through events or a live read.")
    );
}

static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "hue-e2e-test-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn binary_path() -> PathBuf {
    PathBuf::from(std::env::var("HARNESS_BIN").expect("HARNESS_BIN environment variable"))
}

fn cert_fingerprint(der: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, der);
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn run_binary(args: &[String], input: Option<&str>, envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(binary_path());
    command.args(args);
    command.env_clear();
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    if input.is_some() {
        command.stdin(Stdio::piped());
    } else {
        command.stdin(Stdio::null());
    }
    for (name, value) in envs {
        command.env(name, value);
    }
    let mut child = command.spawn().expect("spawn harness binary");
    if let Some(input) = input {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input.as_bytes());
        }
    }
    child.wait_with_output().expect("wait for harness binary")
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_no_secret(label: &str, text: &str, secret: &str) {
    assert!(
        !text.contains(secret),
        "{label} leaked secret {secret:?}: {text}"
    );
}

fn wait_until(label: &str, timeout: Duration, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {label}");
}

fn wait_for_log_contains(path: &Path, needle: &str, timeout: Duration) {
    wait_until(
        &format!("state log to contain {needle}"),
        timeout,
        || {
            std::fs::read_to_string(path)
                .map(|text| text.contains(needle))
                .unwrap_or(false)
        },
    );
}

fn write_config(dir: &TempDir, base_url: &str) -> PathBuf {
    write_config_with_rounds(dir, base_url, 6)
}

fn write_config_with_rounds(dir: &TempDir, base_url: &str, max_tool_rounds: u64) -> PathBuf {
    let path = dir.path().join("config.json");
    let document = json!({
        "apiToken": MODEL_TOKEN,
        "baseUrl": format!("{base_url}/v1"),
        "model": "deepseek-v4.1-flash",
        "systemPrompt": SYSTEM_PROMPT,
        "contextWindowTokens": 100000,
        "reservedOutputTokens": 1000,
        "safetyMarginTokens": 64,
        "maxToolOutputBytes": 16384,
        "maxToolRounds": max_tool_rounds
    });
    std::fs::write(&path, document.to_string()).expect("write config");
    path
}

fn write_colored_config(dir: &TempDir, base_url: &str) -> PathBuf {
    let path = write_config(dir, base_url);
    let mut document: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read config"))
            .expect("config JSON");
    document["textColor"] = json!("#000000");
    document["thinkingTextColor"] = json!("#ff0000");
    document["toolCallColor"] = json!("#0000ff");
    document["agentResponseColor"] = json!("#00ff00");
    document["notificationColor"] = json!("#ff00ff");
    std::fs::write(&path, document.to_string()).expect("write colored config");
    path
}

fn e2e_scheduler_store(data_dir: &Path) -> SchedulerStore {
    let scheduler_path = data_dir.join("hue-lights").join("scheduler.json");
    std::fs::create_dir_all(scheduler_path.parent().expect("scheduler parent"))
        .expect("scheduler dir");
    SchedulerStore::new(scheduler_path)
}

fn seed_e2e_terminal_job(
    data_dir: &Path,
    created_at_ms: u64,
    completed_at_ms: u64,
    request_id: &str,
) -> String {
    let store = e2e_scheduler_store(data_dir);
    let baseline = Baseline::new(BTreeMap::from([(
        "light-a".to_owned(),
        json!({"on": {"on": false}}),
    )]))
    .expect("baseline");
    let target = TargetSpec::from_id("light-a", Some(SchedulerTargetKind::Light))
        .expect("target spec");
    let write_spec = WriteSpec::new(vec![
        TargetWriteSpec::new(target, LightState::new().with_on(true)).expect("target write spec"),
    ])
    .expect("write spec");
    let new_job = NewJob::new(
        request_id,
        Trigger::Delay { delay_ms: 1_000 },
        write_spec,
        baseline,
    )
    .with_options(JobOptions::new().with_bridge_time_zone("UTC"));
    let job = match store.add_job(created_at_ms, new_job).expect("add scheduled job") {
        AddJobOutcome::Created(job) | AddJobOutcome::Existing(job) => job,
    };
    let job_id = job.job_id().to_owned();
    let terminal = TerminalResult::new(TerminalStatus::Fired, completed_at_ms)
        .with_summary("completed in e2e test")
        .with_diagnostics(vec!["e2e test completed".to_owned()])
        .with_targets(vec![
            TargetResult::new("light-a", TargetResultStatus::AppliedVerified)
                .with_verified(true, Vec::new())
                .with_diagnostics(vec!["ok".to_owned()]),
        ])
        .with_attempts(1);
    let job_id_for_update = job_id.clone();
    store
        .update(|data| {
            data.mark_terminal(&job_id_for_update, terminal)?;
            Ok(())
        })
        .expect("seed e2e terminal job");
    job_id
}

fn admit_e2e_scheduler_notification(
    data_dir: &Path,
    job_id: &str,
    completed_at_ms: u64,
    request_id: &str,
    text: &str,
    extra_metadata: Value,
) -> String {
    let store = e2e_scheduler_store(data_dir);
    let notification_id = notification_id_for_job(job_id);
    let mut metadata = serde_json::Map::new();
    metadata.insert("notification_id".to_owned(), json!(notification_id));
    metadata.insert("job_id".to_owned(), json!(job_id));
    metadata.insert("request_id".to_owned(), json!(request_id));
    metadata.insert("status".to_owned(), json!("fired"));
    metadata.insert("completed_at_ms".to_owned(), json!(completed_at_ms));
    metadata.insert(
        "completed_at".to_owned(),
        json!(format_utc_ms(completed_at_ms)),
    );
    metadata.insert("bridge_time_zone".to_owned(), json!("UTC"));
    metadata.insert("summary".to_owned(), json!("completed in e2e test"));
    if let Some(extra) = extra_metadata.as_object() {
        for (key, value) in extra {
            metadata.insert(key.clone(), value.clone());
        }
    }
    let job_id_for_update = job_id.to_owned();
    let metadata_for_update = metadata.clone();
    store
        .update(|data| {
            data.admit_notification(
                &job_id_for_update,
                TerminalStatus::Fired,
                completed_at_ms,
                text.to_owned(),
                metadata_for_update.clone(),
            )?;
            Ok(())
        })
        .expect("admit e2e scheduler notification");
    notification_id
}

fn seed_e2e_scheduler_notification(
    data_dir: &Path,
    created_at_ms: u64,
    completed_at_ms: u64,
    request_id: &str,
    text: &str,
    extra_metadata: Value,
) -> (String, String) {
    let job_id = seed_e2e_terminal_job(data_dir, created_at_ms, completed_at_ms, request_id);
    let notification_id = admit_e2e_scheduler_notification(
        data_dir,
        &job_id,
        completed_at_ms,
        request_id,
        text,
        extra_metadata,
    );
    (job_id, notification_id)
}

fn bridge_env<'a>(
    fingerprint: &'a str,
    log_path: &'a str,
    data_dir: &'a str,
) -> Vec<(&'a str, &'a str)> {
    vec![
        ("HUE_BRIDGE_CERT_SHA256", fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        ("HUE_STATE_LOG", log_path),
        ("XDG_DATA_HOME", data_dir),
    ]
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn content_length(head: &str) -> usize {
    for line in head.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            return value.trim().parse().unwrap_or(0);
        }
    }
    0
}

fn read_request(stream: &mut TcpStream) -> CapturedRequest {
    let mut buffer = Vec::new();
    let mut temp = [0u8; 1024];
    loop {
        if let Some(position) = find_bytes(&buffer, b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buffer[..position]).to_string();
            let expected = content_length(&head);
            let mut body = buffer[position + 4..].to_vec();
            while body.len() < expected {
                match stream.read(&mut temp) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => body.extend_from_slice(&temp[..read]),
                }
            }
            body.truncate(expected);
            return CapturedRequest { body };
        }
        match stream.read(&mut temp) {
            Ok(0) | Err(_) => {
                return CapturedRequest {
                    body: Vec::new(),
                };
            }
            Ok(read) => buffer.extend_from_slice(&temp[..read]),
        }
    }
}

#[derive(Clone, Debug)]
struct CapturedRequest {
    body: Vec<u8>,
}

impl CapturedRequest {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("request JSON")
    }

    fn messages(&self) -> Vec<Value> {
        self.json()["messages"]
            .as_array()
            .cloned()
            .expect("messages array")
    }
}

fn tool_envelopes(request: &CapturedRequest) -> Vec<Value> {
    request
        .messages()
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| {
            serde_json::from_str::<Value>(
                message["content"].as_str().expect("tool content"),
            )
            .expect("tool envelope JSON")
        })
        .collect()
}

fn synthetic_messages(request: &CapturedRequest) -> Vec<String> {
    request
        .messages()
        .iter()
        .filter_map(|message| message["content"].as_str())
        .filter(|content| content.contains("[synthetic_event"))
        .map(str::to_owned)
        .collect()
}

fn plain_notification_frames(stdout: &str) -> Vec<Value> {
    let lines: Vec<&str> = stdout.lines().collect();
    let banners: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.starts_with("[notification] "))
        .map(|(index, _)| index)
        .collect();
    let mut frames = Vec::new();
    for (position, index) in banners.iter().enumerate() {
        let frame_index = *index + 1;
        assert!(frame_index < lines.len(), "{stdout}");
        assert!(
            lines[frame_index].starts_with("{\"id\":\"notification-"),
            "{stdout}"
        );
        if let Some(next) = banners.get(position + 1) {
            assert!(index < next, "{stdout}");
        }
        frames.push(
            serde_json::from_str::<Value>(lines[frame_index]).expect("notification frame JSON"),
        );
    }
    frames
}

fn terminal_flags(fd: i32) -> libc::termios {
    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    assert_eq!(
        unsafe { libc::tcgetattr(fd, &mut termios) },
        0,
        "tcgetattr failed"
    );
    termios
}

fn open_pty() -> Option<(File, File)> {
    unsafe {
        let master_fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        if master_fd < 0 {
            return None;
        }
        if libc::grantpt(master_fd) != 0 || libc::unlockpt(master_fd) != 0 {
            libc::close(master_fd);
            return None;
        }
        let mut name = [0 as libc::c_char; 128];
        if libc::ptsname_r(master_fd, name.as_mut_ptr(), name.len()) != 0 {
            libc::close(master_fd);
            return None;
        }
        let slave_fd = libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY);
        if slave_fd < 0 {
            libc::close(master_fd);
            return None;
        }
        let mut termios: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(slave_fd, &mut termios) != 0 {
            libc::close(slave_fd);
            libc::close(master_fd);
            return None;
        }
        termios.c_lflag &= !libc::ECHO;
        if libc::tcsetattr(slave_fd, libc::TCSANOW, &termios) != 0 {
            libc::close(slave_fd);
            libc::close(master_fd);
            return None;
        }
        Some((File::from_raw_fd(master_fd), File::from_raw_fd(slave_fd)))
    }
}

struct PtySession {
    master: File,
    control_slave: File,
    child: Child,
    output: Vec<u8>,
    before: libc::termios,
}

impl PtySession {
    fn spawn(args: &[String], envs: &[(&str, &str)]) -> Option<Self> {
        let (master, slave) = open_pty()?;
        let before = terminal_flags(slave.as_raw_fd());
        let stdin = slave.try_clone().ok()?;
        let stdout = slave.try_clone().ok()?;
        let stderr = slave.try_clone().ok()?;
        let mut command = Command::new(binary_path());
        command.args(args);
        command.env_clear();
        for (name, value) in envs {
            command.env(name, value);
        }
        command.stdin(Stdio::from(stdin));
        command.stdout(Stdio::from(stdout));
        command.stderr(Stdio::from(stderr));
        let child = command.spawn().expect("spawn harness binary in pty");
        Some(Self {
            master,
            control_slave: slave,
            child,
            output: Vec::new(),
            before,
        })
    }

    fn output(&self) -> String {
        String::from_utf8_lossy(&self.output).into_owned()
    }

    fn write_all(&mut self, bytes: &[u8]) {
        self.master.write_all(bytes).expect("write pty");
    }

    fn pump(&mut self, timeout: Duration) {
        let fd = self.master.as_raw_fd();
        let timeout_ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        let mut pollfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pollfd, 1, timeout_ms) };
        if ready <= 0 {
            return;
        }
        let mut buffer = [0_u8; 4096];
        let read = unsafe {
            libc::read(
                fd,
                buffer.as_mut_ptr().cast::<libc::c_void>(),
                buffer.len(),
            )
        };
        if read > 0 {
            self.output.extend_from_slice(&buffer[..read as usize]);
        }
    }

    fn read_until<F>(&mut self, timeout: Duration, label: &str, predicate: F) -> String
    where
        F: Fn(&str) -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            let text = self.output();
            if predicate(&text) {
                return text;
            }
            let now = Instant::now();
            if now >= deadline {
                panic!("timed out waiting for {label}; output: {text:?}");
            }
            self.pump((deadline - now).min(Duration::from_millis(50)));
        }
    }

    fn wait_exit(&mut self, timeout: Duration) -> i32 {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                for _ in 0..4 {
                    self.pump(Duration::from_millis(10));
                }
                return status.code().unwrap_or(-1);
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("child did not exit; output: {}", self.output());
            }
            self.pump(Duration::from_millis(20));
        }
    }

    fn restored(&self) -> bool {
        let current = terminal_flags(self.control_slave.as_raw_fd());
        current.c_iflag == self.before.c_iflag
            && current.c_oflag == self.before.c_oflag
            && current.c_cflag == self.before.c_cflag
            && current.c_lflag == self.before.c_lflag
            && current.c_cc[libc::VMIN as usize] == self.before.c_cc[libc::VMIN as usize]
            && current.c_cc[libc::VTIME as usize] == self.before.c_cc[libc::VTIME as usize]
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

struct ResponseSpec {
    status: &'static str,
    content_type: Option<&'static str>,
    body: Vec<u8>,
}

impl ResponseSpec {
    fn status(status: &'static str, body: Value) -> Self {
        Self {
            status,
            content_type: Some("application/json"),
            body: body.to_string().into_bytes(),
        }
    }

    fn sse(events: Vec<Value>) -> Self {
        let mut body = String::new();
        for event in &events {
            body.push_str(&format!("data: {event}\n\n"));
        }
        body.push_str("data: [DONE]\n\n");
        Self {
            status: "200 OK",
            content_type: Some("text/event-stream"),
            body: body.into_bytes(),
        }
    }

    fn write(&self, stream: &mut TcpStream) {
        let mut head = format!(
            "HTTP/1.1 {}\r\nConnection: close\r\nContent-Length: {}\r\n",
            self.status,
            self.body.len()
        );
        if let Some(content_type) = self.content_type {
            head.push_str(&format!("Content-Type: {content_type}\r\n"));
        }
        head.push_str("\r\n");
        if stream.write_all(head.as_bytes()).is_err() {
            return;
        }
        let _ = stream.write_all(&self.body);
        let _ = stream.flush();
    }
}

struct MockModel {
    base_url: String,
    captured: Arc<Mutex<Vec<CapturedRequest>>>,
}

impl MockModel {
    fn start<H>(mut handler: H) -> Self
    where
        H: FnMut(usize, &CapturedRequest) -> ResponseSpec + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let address = listener.local_addr().expect("local addr");
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_thread = Arc::clone(&captured);
        thread::spawn(move || {
            let mut index = 0;
            loop {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let request = read_request(&mut stream);
                captured_thread
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(request.clone());
                let reply = handler(index, &request);
                index += 1;
                reply.write(&mut stream);
                let _ = stream.shutdown(SocketShutdown::Write);
            }
        });
        Self {
            base_url: format!("http://{address}"),
            captured,
        }
    }

    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn requests(&self) -> Vec<CapturedRequest> {
        self.captured
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

fn text_events(content: &str) -> Vec<Value> {
    vec![
        json!({"choices": [{"index": 0, "delta": {"content": content}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
    ]
}

fn tool_call_deltas(calls: &[(&str, &str, &str)]) -> Vec<Value> {
    calls
        .iter()
        .enumerate()
        .map(|(index, (id, name, arguments))| {
            json!({
                "index": index,
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": arguments
                }
            })
        })
        .collect()
}

fn tool_call_events(calls: &[(&str, &str, &str)]) -> Vec<Value> {
    let deltas = tool_call_deltas(calls);
    vec![
        json!({"choices": [{"index": 0, "delta": {"tool_calls": deltas}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}),
    ]
}

fn text_and_tool_call_events(content: &str, calls: &[(&str, &str, &str)]) -> Vec<Value> {
    let deltas = tool_call_deltas(calls);
    vec![
        json!({"choices": [{"index": 0, "delta": {"content": content}}]}),
        json!({"choices": [{"index": 0, "delta": {"tool_calls": deltas}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}),
    ]
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    target: String,
    body: Vec<u8>,
}

impl RecordedRequest {
    fn body_json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("request body JSON")
    }
}

#[derive(Clone)]
enum StreamMessage {
    Data(String),
    Close,
}

struct BridgeState {
    resources: Mutex<Vec<Value>>,
    requests: Mutex<Vec<RecordedRequest>>,
    recalls: Mutex<Vec<(String, Value)>>,
    fail_puts: AtomicUsize,
    reject_stream: AtomicBool,
    stream_connects: AtomicUsize,
    active_streams: AtomicUsize,
    events: tokio::sync::broadcast::Sender<StreamMessage>,
}

impl BridgeState {
    fn new(resources: Vec<Value>) -> Self {
        let (events, _) = tokio::sync::broadcast::channel(64);
        Self {
            resources: Mutex::new(resources),
            requests: Mutex::new(Vec::new()),
            recalls: Mutex::new(Vec::new()),
            fail_puts: AtomicUsize::new(0),
            reject_stream: AtomicBool::new(false),
            stream_connects: AtomicUsize::new(0),
            active_streams: AtomicUsize::new(0),
            events,
        }
    }

    fn fail_next_puts(&self, count: usize) {
        self.fail_puts.store(count, Ordering::SeqCst);
    }

    fn set_reject_stream(&self) {
        self.reject_stream.store(true, Ordering::SeqCst);
    }

    fn add_resource(&self, resource: Value) {
        let mut resources = self
            .resources
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let id = resource.get("id").and_then(Value::as_str).map(str::to_owned);
        let kind = resource
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_owned);
        resources.retain(|existing| {
            !(existing.get("id").and_then(Value::as_str) == id.as_deref()
                && existing.get("type").and_then(Value::as_str) == kind.as_deref())
        });
        resources.push(resource);
    }

    fn remove_resource(&self, kind: &str, id: &str) -> bool {
        let mut resources = self
            .resources
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let before = resources.len();
        resources.retain(|existing| {
            !(existing.get("id").and_then(Value::as_str) == Some(id)
                && existing.get("type").and_then(Value::as_str) == Some(kind))
        });
        resources.len() != before
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn count_requests(&self, method: &str, target: &str) -> usize {
        self.requests()
            .iter()
            .filter(|request| request.method == method && request.target == target)
            .count()
    }

    fn put_request(&self, target: &str) -> Option<RecordedRequest> {
        self.requests()
            .into_iter()
            .filter(|request| request.method == "PUT" && request.target == target)
            .next_back()
    }

    fn recall_requests(&self) -> Vec<(String, Value)> {
        self.recalls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn emit_event(&self, operation: &str, event_id: &str, resources: Vec<Value>) {
        let payload = serde_json::to_string(&json!([{
            "id": event_id,
            "creationtime": "2026-12-27T00:00:00Z",
            "type": operation,
            "data": resources
        }]))
        .expect("payload");
        let _ = self.events.send(StreamMessage::Data(format!(
            "id: {event_id}\ndata: {payload}\n\n"
        )));
    }

    fn emit_update(&self, event_id: &str, resources: Vec<Value>) {
        self.emit_event("update", event_id, resources);
    }

    fn emit_add(&self, event_id: &str, resources: Vec<Value>) {
        self.emit_event("add", event_id, resources);
    }

    fn emit_delete(&self, event_id: &str, resources: Vec<Value>) {
        self.emit_event("delete", event_id, resources);
    }

    fn stream_connects(&self) -> usize {
        self.stream_connects.load(Ordering::SeqCst)
    }

    fn envelope(data: Vec<Value>) -> String {
        json!({"errors": [], "data": data}).to_string()
    }

    fn resource_by_type_and_id(&self, kind: &str, id: &str) -> Option<Value> {
        self.resources
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .find(|resource| {
                resource.get("type").and_then(Value::as_str) == Some(kind)
                    && resource.get("id").and_then(Value::as_str) == Some(id)
            })
            .cloned()
    }

    fn apply_state(&self, kind: &str, id: &str, patch: &Value) -> bool {
        let mut resources = self
            .resources
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(resource) = resources.iter_mut().find(|resource| {
            resource.get("type").and_then(Value::as_str) == Some(kind)
                && resource.get("id").and_then(Value::as_str) == Some(id)
        }) else {
            return false;
        };
        for (key, value) in patch.as_object().into_iter().flatten() {
            if let Some(existing) = resource.get_mut(key) {
                merge_value(existing, value);
            } else {
                resource[key] = value.clone();
            }
        }
        true
    }
}

fn merge_value(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(target_map), Value::Object(patch_map)) => {
            for (key, value) in patch_map {
                if let Some(existing) = target_map.get_mut(key) {
                    merge_value(existing, value);
                } else {
                    target_map.insert(key.clone(), value.clone());
                }
            }
        }
        (target, patch) => {
            *target = patch.clone();
        }
    }
}

struct TestBridge {
    endpoint: BridgeEndpoint,
    state: Arc<BridgeState>,
    stop: Arc<AtomicBool>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
}

impl TestBridge {
    fn start(resources: Vec<Value>) -> Self {
        let state = Arc::new(BridgeState::new(resources));
        let state_for_thread = state.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_for_thread = stop.clone();
        let (address_sender, address_receiver) = std::sync::mpsc::channel();
        let join = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("server runtime");
            runtime.block_on(async move {
                let listener = TokioTcpListener::bind("127.0.0.1:0").await.expect("bind");
                let address = listener.local_addr().expect("local address");
                address_sender.send(address).expect("send address");
                let acceptor = server_acceptor();
                loop {
                    if stop_for_thread.load(Ordering::SeqCst) {
                        break;
                    }
                    match tokio::time::timeout(Duration::from_millis(20), listener.accept()).await
                    {
                        Ok(Ok((socket, _))) => {
                            let acceptor = acceptor.clone();
                            let state = state_for_thread.clone();
                            tokio::spawn(async move {
                                let _ = serve_connection(socket, acceptor, state).await;
                            });
                        }
                        Ok(Err(_)) => break,
                        Err(_) => continue,
                    }
                }
            });
        });
        let address = address_receiver.recv().expect("server address");
        let endpoint =
            BridgeEndpoint::parse(&format!("127.0.0.1:{}", address.port())).expect("endpoint");
        Self {
            endpoint,
            state,
            stop,
            join: Mutex::new(Some(join)),
        }
    }
}

impl Drop for TestBridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let join = self
            .join
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(join) = join {
            let _ = join.join();
        }
    }
}

#[allow(deprecated)]
fn server_acceptor() -> TlsAcceptor {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let certificate = CertificateDer::from(SERVER_CERT_DER.to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(SERVER_KEY_PKCS8_DER.to_vec()));
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .expect("server certificate");
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    TlsAcceptor::from(Arc::new(config))
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

async fn serve_connection(
    socket: TokioTcpStream,
    acceptor: TlsAcceptor,
    state: Arc<BridgeState>,
) -> std::io::Result<()> {
    let mut tls = acceptor.accept(socket).await?;
    let mut buffer = Vec::new();
    let mut scratch = [0_u8; 1024];
    let header_end = loop {
        if let Some(position) = buffer
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
        {
            break position;
        }
        let count = tls.read(&mut scratch).await?;
        if count == 0 {
            return Ok(());
        }
        if buffer.len() + count > 64 * 1024 {
            return Ok(());
        }
        buffer.extend_from_slice(&scratch[..count]);
    };
    let header_text = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let content_length = lines
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("content-length") {
                value.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < content_length {
        let count = tls.read(&mut scratch).await?;
        if count == 0 {
            break;
        }
        body.extend_from_slice(&scratch[..count]);
    }
    body.truncate(content_length);
    state
        .requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(RecordedRequest {
            method: method.clone(),
            target: target.clone(),
            body: body.clone(),
        });
    if method == "GET" && target == "/eventstream/clip/v2" {
        if state.reject_stream.load(Ordering::SeqCst) {
            let response_body = BridgeState::envelope(Vec::new());
            let response = format!(
                "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            tls.write_all(response.as_bytes()).await?;
            tls.flush().await?;
            let _ = tls.shutdown().await;
            return Ok(());
        }
        let mut events = state.events.subscribe();
        let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
        tls.write_all(header.as_bytes()).await?;
        tls.flush().await?;
        state.stream_connects.fetch_add(1, Ordering::SeqCst);
        state.active_streams.fetch_add(1, Ordering::SeqCst);
        let (mut reader, mut writer) = tokio::io::split(tls);
        let reader_state = state.clone();
        let reader_task = tokio::spawn(async move {
            let mut read_buffer = [0_u8; 64];
            loop {
                match reader.read(&mut read_buffer).await {
                    Ok(0) | Err(_) => {
                        let _ = reader_state.events.send(StreamMessage::Close);
                        break;
                    }
                    Ok(_) => continue,
                }
            }
        });
        loop {
            match tokio::time::timeout(Duration::from_secs(1), events.recv()).await {
                Ok(Ok(StreamMessage::Data(chunk))) => {
                    writer.write_all(chunk.as_bytes()).await?;
                    writer.flush().await?;
                }
                Ok(Ok(StreamMessage::Close))
                | Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                Err(_) => {
                    writer.write_all(b": keepalive\n\n").await?;
                    writer.flush().await?;
                }
            }
        }
        reader_task.abort();
        state.active_streams.fetch_sub(1, Ordering::SeqCst);
        let _ = writer.shutdown().await;
        return Ok(());
    }
    let put_fails = || {
        state
            .fail_puts
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                remaining.checked_sub(1)
            })
            .is_ok()
    };
    let (status, response_body) = match (method.as_str(), target.as_str()) {
        ("GET", "/clip/v2/resource") => {
            let resources = state
                .resources
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            (200, BridgeState::envelope(resources))
        }
        ("GET", "/clip/v2/resource/bridge") => {
            let bridge = state
                .resources
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .iter()
                .find(|resource| resource.get("type").and_then(Value::as_str) == Some("bridge"))
                .cloned();
            match bridge {
                Some(bridge) => (200, BridgeState::envelope(vec![bridge])),
                None => (404, BridgeState::envelope(Vec::new())),
            }
        }
        ("GET", path)
            if path.starts_with("/clip/v2/resource/light/")
                || path.starts_with("/clip/v2/resource/scene/")
                || path.starts_with("/clip/v2/resource/room/")
                || path.starts_with("/clip/v2/resource/zone/")
                || path.starts_with("/clip/v2/resource/grouped_light/")
                || path.starts_with("/clip/v2/resource/zigbee_device_discovery/") =>
        {
            let mut segments = path.rsplit('/');
            let id = segments.next().unwrap_or_default();
            let kind = segments.next().unwrap_or_default();
            match state.resource_by_type_and_id(kind, id) {
                Some(resource) => (200, BridgeState::envelope(vec![resource])),
                None => (404, BridgeState::envelope(Vec::new())),
            }
        }
        ("PUT", path)
            if path.starts_with("/clip/v2/resource/light/")
                || path.starts_with("/clip/v2/resource/grouped_light/") =>
        {
            if put_fails() {
                (400, "{\"errors\":[{\"description\":\"rejected\"}],\"data\":[]}".to_owned())
            } else {
                let mut segments = path.rsplit('/');
                let id = segments.next().unwrap_or_default();
                let kind = segments.next().unwrap_or_default();
                let patch: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                if state.apply_state(kind, id, &patch) {
                    if let Some(resource) = state.resource_by_type_and_id(kind, id) {
                        state.emit_update(&format!("evt-put-{id}"), vec![resource]);
                    }
                    let identifier = json!({"rid": id, "rtype": kind});
                    (200, BridgeState::envelope(vec![identifier]))
                } else {
                    (404, BridgeState::envelope(Vec::new()))
                }
            }
        }
        ("PUT", path)
            if path.starts_with("/clip/v2/resource/room/")
                || path.starts_with("/clip/v2/resource/zone/") =>
        {
            if put_fails() {
                (400, "{\"errors\":[{\"description\":\"rejected\"}],\"data\":[]}".to_owned())
            } else {
                let mut segments = path.rsplit('/');
                let id = segments.next().unwrap_or_default();
                let kind = segments.next().unwrap_or_default();
                let patch: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                if state.apply_state(kind, id, &patch) {
                    if let Some(resource) = state.resource_by_type_and_id(kind, id) {
                        state.emit_update(&format!("evt-put-{id}"), vec![resource]);
                    }
                    let identifier = json!({"rid": id, "rtype": kind});
                    (200, BridgeState::envelope(vec![identifier]))
                } else {
                    (404, BridgeState::envelope(Vec::new()))
                }
            }
        }
        ("PUT", path) if path.starts_with("/clip/v2/resource/scene/") => {
            if put_fails() {
                (400, "{\"errors\":[{\"description\":\"rejected\"}],\"data\":[]}".to_owned())
            } else {
                let id = path.rsplit('/').next().unwrap_or_default().to_owned();
                let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let recall = request.get("recall").cloned().unwrap_or(Value::Null);
                state
                    .recalls
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push((id.clone(), recall));
                let identifier = json!({"rid": id, "rtype": "scene"});
                (200, BridgeState::envelope(vec![identifier]))
            }
        }
        ("POST", path)
            if path == "/clip/v2/resource/room" || path == "/clip/v2/resource/zone" =>
        {
            if put_fails() {
                (400, "{\"errors\":[{\"description\":\"rejected\"}],\"data\":[]}".to_owned())
            } else {
                let (kind, id) = if path == "/clip/v2/resource/room" {
                    ("room", "room-new")
                } else {
                    ("zone", "zone-new")
                };
                let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let resource = json!({
                    "id": id,
                    "type": kind,
                    "id_v1": "/groups/new",
                    "children": request.get("children").cloned().unwrap_or_else(|| json!([])),
                    "services": [],
                    "metadata": request.get("metadata").cloned().unwrap_or_else(|| json!({}))
                });
                state.add_resource(resource.clone());
                state.emit_add(&format!("evt-add-{id}"), vec![resource]);
                (
                    200,
                    BridgeState::envelope(vec![json!({"rid": id, "rtype": kind})]),
                )
            }
        }
        ("DELETE", path)
            if path.starts_with("/clip/v2/resource/room/")
                || path.starts_with("/clip/v2/resource/zone/") =>
        {
            if put_fails() {
                (400, "{\"errors\":[{\"description\":\"rejected\"}],\"data\":[]}".to_owned())
            } else {
                let mut segments = path.rsplit('/');
                let id = segments.next().unwrap_or_default();
                let kind = segments.next().unwrap_or_default();
                if state.remove_resource(kind, id) {
                    state.emit_delete(
                        &format!("evt-delete-{id}"),
                        vec![json!({"id": id, "type": kind})],
                    );
                    (
                        200,
                        BridgeState::envelope(vec![json!({"rid": id, "rtype": kind})]),
                    )
                } else {
                    (404, BridgeState::envelope(Vec::new()))
                }
            }
        }
        _ => (404, BridgeState::envelope(Vec::new())),
    };
    let response = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nDate: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        reason(status),
        http_date_now(),
        response_body.len()
    );
    tls.write_all(response.as_bytes()).await?;
    tls.write_all(response_body.as_bytes()).await?;
    tls.flush().await?;
    let _ = tls.shutdown().await;
    Ok(())
}

fn http_date_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = (seconds / 86_400) as i64;
    let day_seconds = seconds % 86_400;
    let hour = day_seconds / 3_600;
    let minute = (day_seconds % 3_600) / 60;
    let second = day_seconds % 60;
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year_base = year_of_era + era * 400;
    let day_of_year =
        day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year_base + 1 } else { year_base };
    let weekdays = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    let weekday = weekdays[(days.rem_euclid(7)) as usize];
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!(
        "{weekday}, {day:02} {} {year:04} {hour:02}:{minute:02}:{second:02} GMT",
        months[(month - 1) as usize]
    )
}

fn bridge_json() -> Value {
    json!({
        "id": "bridge-1",
        "type": "bridge",
        "id_v1": "/bridge/1",
        "owner": {"rid": "device-0", "rtype": "device"},
        "bridge_id": "001788fffe123456",
        "time_zone": {"time_zone": "UTC"}
    })
}

fn light_json(id: &str, name: &str, on: bool, brightness: f64) -> Value {
    json!({
        "id": id,
        "type": "light",
        "id_v1": format!("/lights/{id}"),
        "owner": {"rid": "device-1", "rtype": "device"},
        "metadata": {"name": name, "archetype": "desk_lamp"},
        "on": {"on": on},
        "dimming": {"brightness": brightness, "min_dim_level": 1.0}
    })
}

fn group_json(kind: &str, id: &str, name: &str, light_ids: &[&str]) -> Value {
    let children: Vec<Value> = light_ids
        .iter()
        .map(|id| json!({"rid": id, "rtype": "light"}))
        .collect();
    json!({
        "id": id,
        "type": kind,
        "id_v1": format!("/groups/{id}"),
        "children": children,
        "services": [],
        "metadata": {"name": name, "archetype": "living_room"}
    })
}

fn grouped_light_json(
    id: &str,
    owner_rid: &str,
    owner_rtype: &str,
    on: bool,
    brightness: f64,
) -> Value {
    json!({
        "id": id,
        "type": "grouped_light",
        "id_v1": format!("/groups/{id}"),
        "owner": {"rid": owner_rid, "rtype": owner_rtype},
        "on": {"on": on},
        "dimming": {"brightness": brightness}
    })
}

fn scene_json(id: &str, name: &str, group_rid: &str) -> Value {
    json!({
        "id": id,
        "type": "scene",
        "id_v1": format!("/scenes/{id}"),
        "actions": [],
        "group": {"rid": group_rid, "rtype": "room"},
        "metadata": {"name": name},
        "status": {"active": "inactive"},
        "speed": 1.0,
        "auto_dynamic": false
    })
}

fn smart_scene_json(id: &str, name: &str, state: &str) -> Value {
    json!({
        "id": id,
        "type": "smart_scene",
        "id_v1": format!("/smart_scenes/{id}"),
        "metadata": {"name": name},
        "group": {"rid": "room-1", "rtype": "room"},
        "week_timeslots": [{
            "recurrence": ["monday"],
            "timeslots": [{
                "start_time": {"kind": "time", "time": {"hour": 7, "minute": 30}},
                "target": {"rid": "scene-1", "rtype": "scene"}
            }]
        }],
        "transition_duration": 300000,
        "state": state,
        "active_timeslot": {"timeslot_id": 1, "weekday": "monday"}
    })
}

fn behavior_script_json() -> Value {
    json!({
        "id": "script-1",
        "type": "behavior_script",
        "id_v1": "/behavior_scripts/1",
        "metadata": {"name": "Slow ramp", "category": "automation"},
        "description": "Fades lights slowly",
        "version": "1.0.0",
        "configuration_schema": {
            "type": "object",
            "properties": {"duration": {"type": "integer"}},
            "required": ["duration"],
            "additionalProperties": false
        },
        "state_schema": {"type": "object"},
        "trigger_schema": {"type": "object"}
    })
}

fn behavior_instance_json(status: &str) -> Value {
    json!({
        "id": "instance-1",
        "type": "behavior_instance",
        "id_v1": "/behavior_instances/1",
        "script_id": "script-1",
        "enabled": true,
        "configuration": {"duration": 60000},
        "metadata": {"name": "Ramp instance"},
        "state": {"status": status},
        "status": status,
        "dependees": [{
            "target": {"rid": "light-a", "rtype": "light"},
            "level": "critical",
            "type": "ResourceDependee"
        }]
    })
}

fn device_json() -> Value {
    json!({
        "id": "device-1",
        "type": "device",
        "id_v1": "/devices/1",
        "metadata": {"name": "Lamp device", "archetype": "desk_lamp"},
        "owner": {"rid": "bridge-1", "rtype": "bridge"}
    })
}

fn zigbee_device_discovery_json() -> Value {
    json!({
        "id": "discovery-1",
        "type": "zigbee_device_discovery",
        "id_v1": "/discovery/1",
        "owner": {"rid": "bridge-1", "rtype": "bridge"},
        "status": "ready",
        "action": {"action_type_values": ["search"]}
    })
}

fn e2e_resources() -> Vec<Value> {
    vec![
        bridge_json(),
        light_json("light-a", "Alpha Lamp", false, 20.0),
        light_json("light-b", "Beta Lamp", true, 80.0),
        group_json("room", "room-1", "Living Room", &["light-a", "light-b"]),
        group_json("zone", "zone-1", "Hall", &["light-a"]),
        grouped_light_json("grouped-room-1", "room-1", "room", false, 20.0),
        grouped_light_json("grouped-zone-1", "zone-1", "zone", true, 50.0),
        scene_json("scene-1", "Evening", "room-1"),
        smart_scene_json("smart-1", "Morning ramp", "active"),
        behavior_script_json(),
        behavior_instance_json("running"),
        device_json(),
        zigbee_device_discovery_json(),
    ]
}

fn assert_no_secrets(output: &Output, log_contents: &str) {
    assert_no_secret("stdout", &stdout_text(output), MODEL_TOKEN);
    assert_no_secret("stderr", &stderr_text(output), MODEL_TOKEN);
    assert_no_secret("stderr", &stderr_text(output), APP_KEY);
    assert_no_secret("state log", log_contents, MODEL_TOKEN);
    assert_no_secret("state log", log_contents, APP_KEY);
}

fn parse_state_log(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .expect("state log")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("state log record"))
        .collect()
}

fn assert_state_log_records(records: &[Value]) -> Vec<String> {
    assert!(!records.is_empty(), "state log has no records");
    let mut actions = Vec::new();
    let mut sequence = 0u64;
    for (index, record) in records.iter().enumerate() {
        let object = record.as_object().expect("record object");
        assert_eq!(object.len(), 4, "record fields: {record}");
        for field in ["sequence", "timestamp", "action", "delta"] {
            assert!(
                object.contains_key(field),
                "missing record field {field}: {record}"
            );
        }
        for obsolete in ["before", "after", "effects", "changed"] {
            assert!(
                object.get(obsolete).is_none(),
                "obsolete record field {obsolete}: {record}"
            );
        }
        let action = record["action"].as_str().expect("action string");
        if action == "session_started" {
            sequence = 1;
        } else {
            sequence += 1;
        }
        if index == 0 {
            assert_eq!(action, "session_started");
        }
        assert_eq!(
            record["sequence"],
            json!(sequence),
            "record sequence: {record}"
        );
        assert!(
            record["timestamp"]
                .as_str()
                .is_some_and(|value| !value.is_empty()),
            "record timestamp: {record}"
        );
        let delta = record["delta"].as_object().expect("delta object");
        assert_eq!(delta.len(), 3, "delta sections: {record}");
        let mut empty = true;
        for section in ["resources", "state", "fetches"] {
            let map = delta
                .get(section)
                .expect("delta section")
                .as_object()
                .expect("delta section map");
            if !map.is_empty() {
                empty = false;
            }
        }
        if action == "session_started" {
            assert_eq!(record["sequence"], json!(1));
            assert!(empty, "session_started delta must be empty: {record}");
        } else {
            assert!(!empty, "emitted record has empty delta: {record}");
        }
        actions.push(action.to_owned());
    }
    actions
}

#[test]
fn one_shot_tool_roundtrip_mutates_light_and_consumes_results() {
    let temp = TempDir::new("one-shot");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let model = MockModel::start(|index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[(
            "call-set",
            "hue_set_light",
            r#"{"id":"light-a","state":{"on":{"on":true},"dimming":{"brightness":65}}}"#,
        )])),
        1 => ResponseSpec::sse(tool_call_events(&[(
            "call-get",
            "hue_get_light",
            r#"{"id":"light-a"}"#,
        )])),
        _ => ResponseSpec::sse(text_events("Light updated.")),
    });
    let config = write_config(&temp, model.base_url());
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
        "Turn on Alpha".to_owned(),
    ];
    let output = run_binary(&args, None, &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("Light updated."), "{stdout}");
    assert_eq!(stdout.matches("Light updated.").count(), 1, "{stdout}");
    assert!(stdout.contains("[hue_set_light]"), "{stdout}");
    assert!(stdout.contains("[hue_get_light]"), "{stdout}");
    assert!(stdout.contains("[stats] tool step="), "{stdout}");
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("[stats] tool step=")
                && line.contains("hue_set_light")
                && line.ends_with(" ok")),
        "{stdout}"
    );
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("[stats] tool step=")
                && line.contains("hue_get_light")
                && line.ends_with(" ok")),
        "{stdout}"
    );
    assert!(stdout.contains("[stats] assistant step="), "{stdout}");
    assert!(!stdout.contains("[stats] summary"), "{stdout}");
    assert!(!stdout.contains("[I]> "), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    let first = requests[0].json();
    let first_tools = first["tools"].as_array().expect("tools");
    assert_model_tool_definitions(first_tools);
    let first_messages = requests[0].messages();
    assert_eq!(first_messages[0]["content"], SYSTEM_PROMPT);
    assert!(first_messages[1]["content"]
        .as_str()
        .expect("snapshot")
        .contains("Alpha Lamp"));

    let set_results = tool_envelopes(&requests[1]);
    assert_eq!(set_results.len(), 1);
    assert_eq!(set_results[0]["ok"], true);
    assert_eq!(set_results[0]["result"]["resource_id"], "light-a");
    assert_eq!(set_results[0]["result"]["resource_type"], "light");
    assert_eq!(set_results[0]["result"]["state"]["on"]["on"], true);
    assert_eq!(
        set_results[0]["result"]["state"]["dimming"]["brightness"],
        65.0
    );
    assert_eq!(set_results[0]["result"]["verified"], true);
    assert_eq!(set_results[0]["result"]["observed"]["on"]["on"], true);
    assert_eq!(
        set_results[0]["result"]["observed"]["dimming"]["brightness"],
        65.0
    );

    let get_results = tool_envelopes(&requests[2]);
    assert_eq!(get_results.len(), 2);
    let last = get_results.last().expect("get result");
    assert_eq!(last["ok"], true);
    assert_eq!(last["result"]["light"]["id"], "light-a");
    assert_eq!(last["result"]["light"]["on"]["on"], true);
    assert_eq!(last["result"]["light"]["dimming"]["brightness"], 65.0);

    let put = bridge
        .state
        .put_request("/clip/v2/resource/light/light-a")
        .expect("set light request");
    assert_eq!(
        put.body_json(),
        json!({"on": {"on": true}, "dimming": {"brightness": 65.0}})
    );
    let log_contents = std::fs::read_to_string(&log_path).expect("state log");
    let records = parse_state_log(&log_path);
    let actions = assert_state_log_records(&records);
    assert_eq!(actions[0], "session_started");
    assert_eq!(actions[1], "seed_started");
    assert!(!actions.iter().any(|action| action == "set_applied"));
    assert!(
        actions.iter().any(|action| action == "event_received")
            || actions.iter().any(|action| action == "resources_stored")
    );
    let seed = records
        .iter()
        .find(|record| record["action"] == "seed_started")
        .expect("seed_started record");
    assert_eq!(
        seed["delta"]["state"]["seed_status"],
        json!({"before": {"state": "idle"}, "after": {"state": "loading"}})
    );
    let seeded = records
        .iter()
        .find(|record| record["action"] == "seed_succeeded")
        .expect("seed_succeeded record");
    assert!(seeded["delta"]["resources"]["light/light-a"]
        .get("after")
        .is_some());
    assert_no_secrets(&output, &log_contents);
}

#[test]
fn one_shot_lists_scheduling_and_diagnostic_resources() {
    let temp = TempDir::new("scheduling-resources");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let model = MockModel::start(|index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[(
            "call-smart",
            "hue_list_smart_scenes",
            "{}",
        )])),
        1 => ResponseSpec::sse(tool_call_events(&[(
            "call-instance",
            "hue_list_behavior_instances",
            "{}",
        )])),
        2 => ResponseSpec::sse(tool_call_events(&[(
            "call-script",
            "hue_list_behavior_scripts",
            "{}",
        )])),
        3 => ResponseSpec::sse(tool_call_events(&[(
            "call-device",
            "hue_list_resources",
            r#"{"type":"device"}"#,
        )])),
        4 => ResponseSpec::sse(tool_call_events(&[(
            "call-discovery-get",
            "hue_get_resource",
            r#"{"type":"zigbee_device_discovery","id":"discovery-1"}"#,
        )])),
        5 => ResponseSpec::sse(tool_call_events(&[(
            "call-discovery-list",
            "hue_list_resources",
            r#"{"type":"zigbee_device_discovery"}"#,
        )])),
        6 => ResponseSpec::sse(tool_call_events(&[(
            "call-diagnostic-rejected",
            "hue_list_resources",
            r#"{"type":"light"}"#,
        )])),
        _ => ResponseSpec::sse(text_events("Scheduling resources listed.")),
    });
    let config = write_config_with_rounds(&temp, model.base_url(), 12);
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
        "List scheduling resources".to_owned(),
    ];
    let output = run_binary(&args, None, &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("Scheduling resources listed."), "{stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);
    assert_no_secret("stderr", &stderr_text(&output), MODEL_TOKEN);
    assert_no_secret("stderr", &stderr_text(&output), APP_KEY);

    let requests = model.requests();
    assert_eq!(requests.len(), 8);
    let first = requests[0].json();
    let first_tools = first["tools"].as_array().expect("tools");
    assert_model_tool_definitions(first_tools);
    let snapshot = first["messages"][1]["content"]
        .as_str()
        .expect("snapshot");
    assert!(snapshot.starts_with("Lights:\n"));
    assert!(snapshot.contains("Alpha Lamp"));
    assert!(!snapshot.contains("smart-1"));
    assert!(!snapshot.contains("instance-1"));
    assert!(!snapshot.contains("device-1"));

    let smart_results = tool_envelopes(&requests[1]);
    assert_eq!(smart_results.len(), 1);
    assert_eq!(smart_results[0]["ok"], true);
    let smart_scenes = smart_results[0]["result"]["smart_scenes"]
        .as_array()
        .expect("smart scenes");
    assert_eq!(smart_scenes.len(), 1);
    assert_eq!(smart_scenes[0]["id"], "smart-1");
    assert_eq!(smart_scenes[0]["name"], "Morning ramp");
    assert_eq!(smart_scenes[0]["group_id"], "room-1");
    assert_eq!(smart_scenes[0]["state"], "active");
    assert_eq!(smart_scenes[0]["transition_duration"], 300000);

    let instance_results = tool_envelopes(&requests[2]);
    assert_eq!(instance_results.len(), 2);
    assert_eq!(instance_results[1]["ok"], true);
    let instances = instance_results[1]["result"]["behavior_instances"]
        .as_array()
        .expect("behavior instances");
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[0]["id"], "instance-1");
    assert_eq!(instances[0]["name"], "Ramp instance");
    assert_eq!(instances[0]["script_id"], "script-1");
    assert_eq!(instances[0]["enabled"], true);
    assert_eq!(instances[0]["status"], "running");

    let script_results = tool_envelopes(&requests[3]);
    assert_eq!(script_results.len(), 3);
    assert_eq!(script_results[2]["ok"], true);
    let scripts = script_results[2]["result"]["behavior_scripts"]
        .as_array()
        .expect("behavior scripts");
    assert_eq!(scripts.len(), 1);
    assert_eq!(scripts[0]["id"], "script-1");
    assert_eq!(scripts[0]["name"], "Slow ramp");
    assert_eq!(scripts[0]["category"], "automation");
    assert_eq!(scripts[0]["version"], "1.0.0");
    assert_eq!(scripts[0]["description"], "Fades lights slowly");

    let device_results = tool_envelopes(&requests[4]);
    assert_eq!(device_results.len(), 4);
    assert_eq!(device_results[3]["ok"], true);
    let devices = device_results[3]["result"]["resources"]
        .as_array()
        .expect("resources");
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["id"], "device-1");
    assert_eq!(devices[0]["type"], "device");
    assert_eq!(devices[0]["name"], "Lamp device");
    assert_eq!(devices[0]["owner_id"], "bridge-1");

    let discovery_result = tool_envelopes(&requests[5]);
    assert_eq!(discovery_result.len(), 5);
    assert_eq!(discovery_result[4]["ok"], true);
    assert_eq!(discovery_result[4]["result"]["resource"]["id"], "discovery-1");
    assert_eq!(
        discovery_result[4]["result"]["resource"]["type"],
        "zigbee_device_discovery"
    );
    assert_eq!(discovery_result[4]["result"]["resource"]["status"], "ready");
    assert_eq!(
        discovery_result[4]["result"]["resource"]["action"]["action_type_values"],
        json!(["search"])
    );

    let discovery_list = tool_envelopes(&requests[6]);
    assert_eq!(discovery_list.len(), 6);
    assert_eq!(discovery_list[5]["ok"], true);
    let discoveries = discovery_list[5]["result"]["resources"]
        .as_array()
        .expect("discovery resources");
    assert_eq!(discoveries.len(), 1);
    assert_eq!(discoveries[0]["id"], "discovery-1");
    assert_eq!(discoveries[0]["type"], "zigbee_device_discovery");

    let rejected_diagnostic = tool_envelopes(&requests[7]);
    assert_eq!(rejected_diagnostic.len(), 7);
    assert_eq!(rejected_diagnostic[6]["ok"], false);
    assert_eq!(rejected_diagnostic[6]["error"]["category"], "validation");
    assert!(rejected_diagnostic[6]["error"]["message"]
        .as_str()
        .expect("message")
        .contains("zigbee_device_discovery"));

    let log_contents = std::fs::read_to_string(&log_path).expect("state log");
    assert_no_secret("state log", &log_contents, MODEL_TOKEN);
    assert_no_secret("state log", &log_contents, APP_KEY);
}

#[test]
fn one_shot_group_lifecycle_and_membership_cover_writes_noops_and_errors() {
    let temp = TempDir::new("group-lifecycle");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let model = MockModel::start(|index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[(
            "call-create",
            "hue_create_group",
            r#"{"kind":"room","metadata":{"name":"Studio","archetype":"office"},"add":[{"id":"light-a","kind":"light"}],"request_id":"req-create"}"#,
        )])),
        1 => ResponseSpec::sse(tool_call_events(&[(
            "call-update",
            "hue_update_group",
            r#"{"group":{"name":"Living Room","kind":"room"},"metadata":{"name":"Lounge"},"request_id":"req-update"}"#,
        )])),
        2 => ResponseSpec::sse(tool_call_events(&[(
            "call-members",
            "hue_set_group_members",
            r#"{"targets":[{"group":{"id":"zone-1"},"add":[{"id":"light-b","kind":"light"}],"remove":[{"id":"light-a","kind":"light"}]}],"request_id":"req-members"}"#,
        )])),
        3 => ResponseSpec::sse(tool_call_events(&[(
            "call-noop",
            "hue_set_group_members",
            r#"{"targets":[{"group":{"id":"zone-1"},"add":[{"id":"light-b","kind":"light"}]}]}"#,
        )])),
        4 => ResponseSpec::sse(tool_call_events(&[(
            "call-empty",
            "hue_set_group_members",
            r#"{"targets":[{"group":{"id":"zone-1"},"remove":[{"id":"light-b","kind":"light"}]}]}"#,
        )])),
        5 => ResponseSpec::sse(tool_call_events(&[(
            "call-blocked",
            "hue_delete_group",
            r#"{"group":{"id":"room-1"}}"#,
        )])),
        6 => ResponseSpec::sse(tool_call_events(&[(
            "call-delete",
            "hue_delete_group",
            r#"{"group":{"id":"room-1"},"force":true,"request_id":"req-delete"}"#,
        )])),
        _ => ResponseSpec::sse(text_events("Group lifecycle complete.")),
    });
    let config = write_config_with_rounds(&temp, model.base_url(), 12);
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
        "Manage groups".to_owned(),
    ];
    let output = run_binary(&args, None, &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("Group lifecycle complete."), "{stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));
    let log_contents = std::fs::read_to_string(&log_path).expect("state log");
    assert_no_secrets(&output, &log_contents);

    let requests = model.requests();
    assert_eq!(requests.len(), 8);
    let first = requests[0].json();
    assert_model_tool_definitions(first["tools"].as_array().expect("tools"));

    let created = tool_envelopes(&requests[1]);
    assert_eq!(created.len(), 1);
    assert_eq!(created[0]["ok"], true);
    assert_eq!(created[0]["result"]["request_id"], "req-create");
    assert_eq!(created[0]["result"]["resource_id"], "room-new");
    assert_eq!(created[0]["result"]["resource_type"], "room");
    assert_eq!(created[0]["result"]["verified"], true);
    assert_eq!(created[0]["result"]["status"], "applied_verified");
    assert_eq!(created[0]["result"]["state"]["kind"], "room");
    assert_eq!(created[0]["result"]["state"]["metadata"]["name"], "Studio");
    assert_eq!(
        created[0]["result"]["state"]["metadata"]["archetype"],
        "office"
    );
    assert_eq!(
        created[0]["result"]["state"]["children"],
        json!([{"rid": "device-1", "rtype": "device"}])
    );

    let updated = tool_envelopes(&requests[2]);
    assert_eq!(updated.len(), 2);
    assert_eq!(updated[1]["ok"], true);
    assert_eq!(updated[1]["result"]["request_id"], "req-update");
    assert_eq!(updated[1]["result"]["resource_id"], "room-1");
    assert_eq!(updated[1]["result"]["resource_type"], "room");
    assert_eq!(updated[1]["result"]["verified"], true);
    assert_eq!(updated[1]["result"]["status"], "applied_verified");
    assert_eq!(updated[1]["result"]["state"]["kind"], "room");
    assert_eq!(updated[1]["result"]["state"]["metadata"]["name"], "Lounge");
    assert!(updated[1]["result"]["state"].get("children").is_none());

    let members = tool_envelopes(&requests[3]);
    assert_eq!(members.len(), 3);
    assert_eq!(members[2]["ok"], true);
    assert_eq!(members[2]["result"]["request_id"], "req-members");
    assert_eq!(members[2]["result"]["verified"], true);
    assert_eq!(members[2]["result"]["status"], "applied_verified");
    let member = &members[2]["result"]["results"][0];
    assert_eq!(member["resource_id"], "zone-1");
    assert_eq!(member["resource_type"], "zone");
    assert_eq!(member["verified"], true);
    assert_eq!(member["status"], "applied_verified");
    assert_eq!(member["reason"], "confirmed");
    assert_eq!(member["state"]["kind"], "zone");
    assert_eq!(member["state"]["changed"], true);
    assert_eq!(member["state"]["added_light_ids"], json!(["light-b"]));
    assert_eq!(member["state"]["removed_light_ids"], json!(["light-a"]));
    assert_eq!(
        member["state"]["affected_light_ids"],
        json!(["light-a", "light-b"])
    );
    assert_eq!(member["state"]["grouped_light_id"], "grouped-zone-1");
    assert_eq!(member["state"]["grouped_light_present"], true);

    let noop = tool_envelopes(&requests[4]);
    assert_eq!(noop.len(), 4);
    assert_eq!(noop[3]["ok"], true);
    assert_eq!(noop[3]["result"]["verified"], true);
    assert_eq!(noop[3]["result"]["status"], "unchanged");
    let noop_entry = &noop[3]["result"]["results"][0];
    assert_eq!(noop_entry["resource_id"], "zone-1");
    assert_eq!(noop_entry["status"], "unchanged");
    assert_eq!(noop_entry["reason"], "no_change");
    assert_eq!(noop_entry["verified"], true);
    assert_eq!(noop_entry["state"]["changed"], false);
    assert_eq!(noop_entry["state"]["added_light_ids"], json!([]));
    assert_eq!(noop_entry["verification_attempts"], json!([]));

    let empty = tool_envelopes(&requests[5]);
    assert_eq!(empty.len(), 5);
    assert_eq!(empty[4]["ok"], false);
    assert_eq!(empty[4]["error"]["category"], "validation");
    assert!(empty[4]["error"]["message"]
        .as_str()
        .expect("message")
        .contains("allow_empty"));

    let blocked = tool_envelopes(&requests[6]);
    assert_eq!(blocked.len(), 6);
    assert_eq!(blocked[5]["ok"], false);
    assert_eq!(blocked[5]["error"]["category"], "validation");
    let blocked_message = blocked[5]["error"]["message"].as_str().expect("message");
    assert!(blocked_message.contains("scene-1"), "{blocked_message}");
    assert!(blocked_message.contains("smart-1"), "{blocked_message}");
    assert!(blocked_message.contains("force"), "{blocked_message}");

    let deleted = tool_envelopes(&requests[7]);
    assert_eq!(deleted.len(), 7);
    assert_eq!(deleted[6]["ok"], true);
    assert_eq!(deleted[6]["result"]["request_id"], "req-delete");
    assert_eq!(deleted[6]["result"]["resource_id"], "room-1");
    assert_eq!(deleted[6]["result"]["resource_type"], "room");
    assert_eq!(deleted[6]["result"]["verified"], true);
    assert_eq!(deleted[6]["result"]["status"], "applied_verified");
    assert_eq!(deleted[6]["result"]["state"]["kind"], "room");
    assert_eq!(
        deleted[6]["result"]["state"]["detached_children"],
        json!([
            {"rid": "light-a", "rtype": "light"},
            {"rid": "light-b", "rtype": "light"}
        ])
    );
    assert_eq!(
        deleted[6]["result"]["state"]["grouped_light_id"],
        "grouped-room-1"
    );
    assert!(deleted[6]["result"]["state"].get("children").is_none());

    let recorded = bridge.state.requests();
    let create_room = recorded
        .iter()
        .find(|request| {
            request.method == "POST" && request.target == "/clip/v2/resource/room"
        })
        .expect("create room request");
    assert_eq!(
        create_room.body_json(),
        json!({
            "metadata": {"name": "Studio", "archetype": "office"},
            "children": [{"rid": "device-1", "rtype": "device"}]
        })
    );
    let update_room = recorded
        .iter()
        .find(|request| {
            request.method == "PUT" && request.target == "/clip/v2/resource/room/room-1"
        })
        .expect("update room request");
    assert_eq!(
        update_room.body_json(),
        json!({"metadata": {"name": "Lounge"}})
    );
    let zone_puts: Vec<_> = recorded
        .iter()
        .filter(|request| {
            request.method == "PUT" && request.target == "/clip/v2/resource/zone/zone-1"
        })
        .collect();
    assert_eq!(zone_puts.len(), 1);
    assert_eq!(
        zone_puts[0].body_json(),
        json!({"children": [{"rid": "light-b", "rtype": "light"}]})
    );
    assert_eq!(
        bridge.state.count_requests("DELETE", "/clip/v2/resource/room/room-1"),
        1
    );
    assert_eq!(bridge.state.count_requests("DELETE", "/clip/v2/resource/zone/zone-1"), 0);
}

#[test]
fn build_info_reports_resolved_default_config_path() {
    let xdg = TempDir::new("build-info-xdg");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let model = MockModel::start(|index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[(
            "call-build-info",
            "build_info",
            "{}",
        )])),
        _ => ResponseSpec::sse(text_events("Build info returned.")),
    });
    let written = write_config(&xdg, model.base_url());
    let config_dir = xdg.path().join("hue-lights");
    std::fs::create_dir_all(&config_dir).expect("config dir");
    let default_config = config_dir.join("config.json");
    std::fs::rename(&written, &default_config).expect("move config");
    let expected_path = default_config.to_string_lossy().into_owned();
    let log_path = xdg.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let xdg_text = xdg.path().to_string_lossy().into_owned();
    let data_text = xdg.path().join("xdg-data").to_string_lossy().into_owned();
    let mut envs = bridge_env(&fingerprint, &log_text, &data_text);
    envs.push(("XDG_CONFIG_HOME", &xdg_text));
    let args = vec![
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
        "What build is this?".to_owned(),
    ];
    let output = run_binary(&args, None, &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("Build info returned."), "{stdout}");
    assert!(stdout.contains("[build_info]"), "{stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);
    assert_no_secret("stderr", &stderr_text(&output), MODEL_TOKEN);
    assert_no_secret("stderr", &stderr_text(&output), APP_KEY);
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let first = requests[0].json();
    let tools = first["tools"].as_array().expect("tools");
    assert_model_tool_definitions(tools);
    let tools_text = serde_json::to_string(tools).expect("tools JSON");
    assert_no_secret("tool definitions", &tools_text, MODEL_TOKEN);
    assert_no_secret("tool definitions", &tools_text, APP_KEY);
    let build_tool = tools
        .iter()
        .find(|tool| tool["function"]["name"] == "build_info")
        .expect("build_info tool definition");
    assert_eq!(
        build_tool["function"]["description"],
        json!("Return build and configuration information for this harness.")
    );
    assert_eq!(
        build_tool["function"]["parameters"],
        json!({"type": "object", "properties": {}})
    );
    let second_messages = requests[1].messages();
    let tool_message = second_messages
        .iter()
        .find(|message| message["role"] == "tool")
        .expect("tool result message");
    let tool_content = tool_message["content"].as_str().expect("tool content");
    assert_no_secret("tool result", tool_content, MODEL_TOKEN);
    assert_no_secret("tool result", tool_content, APP_KEY);
    let result: Value = serde_json::from_str(tool_content).expect("build info JSON");
    assert_eq!(result["configPath"], json!(expected_path));
    assert!(!result["version"].as_str().expect("version").is_empty());
    assert!(!result["commit"].as_str().expect("commit").is_empty());
    let libharness = result["libharness"].as_object().expect("libharness object");
    assert_eq!(libharness.len(), 2);
    assert!(
        !libharness["version"]
            .as_str()
            .expect("libharness version")
            .is_empty()
    );
    assert!(
        !libharness["commit"]
            .as_str()
            .expect("libharness commit")
            .is_empty()
    );
}

#[test]
fn repl_group_and_scene_operations_consume_tool_results() {
    let temp = TempDir::new("repl");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let model = MockModel::start(|index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[(
            "call-group",
            "hue_set_group",
            r#"{"id":"grouped-room-1","state":{"on":{"on":true},"dimming":{"brightness":40}}}"#,
        )])),
        1 => ResponseSpec::sse(text_events("Group set.")),
        2 => ResponseSpec::sse(tool_call_events(&[(
            "call-recall",
            "hue_recall_scene",
            r#"{"id":"scene-1","recall":{"action":"active","duration":250}}"#,
        )])),
        _ => ResponseSpec::sse(text_events("Scene recalled.")),
    });
    let config = write_config(&temp, model.base_url());
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
    ];
    let output = run_binary(&args, Some("Set the group\nRecall the scene\n/exit\n"), &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("Group set."), "{stdout}");
    assert!(stdout.contains("Scene recalled."), "{stdout}");
    assert_eq!(stdout.matches("Group set.").count(), 1, "{stdout}");
    assert_eq!(stdout.matches("Scene recalled.").count(), 1, "{stdout}");
    assert!(stdout.contains("[hue_set_group]"), "{stdout}");
    assert!(stdout.contains("[hue_recall_scene]"), "{stdout}");
    assert!(stdout.contains("[I]> "), "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=2 assistant_steps=4 tool_calls=2"), "{stdout}");
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("[stats] tool step=")
                && line.contains("hue_set_group")
                && line.ends_with(" ok")),
        "{stdout}"
    );
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("[stats] tool step=")
                && line.contains("hue_recall_scene")
                && line.ends_with(" ok")),
        "{stdout}"
    );
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));

    let requests = model.requests();
    assert_eq!(requests.len(), 4);
    let first_messages = requests[0].messages();
    assert_eq!(first_messages[0]["content"], SYSTEM_PROMPT);
    assert!(first_messages[1]["content"]
        .as_str()
        .expect("snapshot")
        .contains("Living Room"));

    let group_results = tool_envelopes(&requests[1]);
    assert_eq!(group_results.len(), 1);
    assert_eq!(group_results[0]["ok"], true);
    assert_eq!(group_results[0]["result"]["resource_id"], "grouped-room-1");
    assert_eq!(group_results[0]["result"]["resource_type"], "grouped_light");
    assert_eq!(group_results[0]["result"]["state"]["on"]["on"], true);
    assert_eq!(
        group_results[0]["result"]["state"]["dimming"]["brightness"],
        40.0
    );
    assert_eq!(group_results[0]["result"]["verified"], true);
    assert_eq!(group_results[0]["result"]["observed"]["on"]["on"], true);
    assert_eq!(
        group_results[0]["result"]["observed"]["dimming"]["brightness"],
        40.0
    );

    let second_turn_messages = requests[2].messages();
    assert!(second_turn_messages
        .iter()
        .any(|message| message["role"] == "assistant" && message["content"] == "Group set."));
    assert_eq!(
        second_turn_messages
            .last()
            .expect("last message")["content"],
        "Recall the scene"
    );

    let recall_results = tool_envelopes(&requests[3]);
    assert_eq!(recall_results.len(), 2);
    let last = recall_results.last().expect("recall result");
    assert_eq!(last["ok"], true);
    assert_eq!(last["result"]["resource_id"], "scene-1");
    assert_eq!(last["result"]["resource_type"], "scene");
    assert_eq!(last["result"]["recall"]["action"], "active");
    assert_eq!(last["result"]["recall"]["duration"], 250);

    let group_put = bridge
        .state
        .put_request("/clip/v2/resource/grouped_light/grouped-room-1")
        .expect("set group request");
    assert_eq!(
        group_put.body_json(),
        json!({"on": {"on": true}, "dimming": {"brightness": 40.0}})
    );
    let scene_put = bridge
        .state
        .put_request("/clip/v2/resource/scene/scene-1")
        .expect("recall scene request");
    assert_eq!(
        scene_put.body_json(),
        json!({"recall": {"action": "active", "duration": 250}})
    );
    assert_eq!(
        bridge.state.recall_requests(),
        vec![(
            "scene-1".to_owned(),
            json!({"action": "active", "duration": 250})
        )]
    );
    let log_contents = std::fs::read_to_string(&log_path).expect("state log");
    let records = parse_state_log(&log_path);
    let actions = assert_state_log_records(&records);
    assert_eq!(actions[0], "session_started");
    assert_eq!(actions[1], "seed_started");
    assert!(!actions.iter().any(|action| action == "set_applied"));
    assert!(
        actions.iter().any(|action| action == "event_received")
            || actions.iter().any(|action| action == "resources_stored")
    );
    assert!(records.iter().any(|record| {
        record["action"] == "event_received"
            && record["delta"]["resources"]
                .as_object()
                .is_some_and(|resources| !resources.is_empty())
    }));
    let seed = records
        .iter()
        .find(|record| record["action"] == "seed_started")
        .expect("seed_started record");
    assert_eq!(
        seed["delta"]["state"]["seed_status"],
        json!({"before": {"state": "idle"}, "after": {"state": "loading"}})
    );
    assert_no_secrets(&output, &log_contents);
}

#[test]
fn sse_updates_are_visible_to_tool_calls_without_live_fetch() {
    let temp = TempDir::new("sse");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let bridge_state = bridge.state.clone();
    let log_path = temp.path().join("state.jsonl");
    let handler_log = log_path.clone();
    let model = MockModel::start(move |index, _| match index {
        0 => {
            wait_for_log_contains(
                &handler_log,
                "\"listener_connected\"",
                Duration::from_secs(5),
            );
            bridge_state.emit_update(
                "evt-update-1",
                vec![light_json("light-a", "Alpha Lamp", true, 10.0)],
            );
            wait_for_log_contains(&handler_log, "\"event_received\"", Duration::from_secs(5));
            ResponseSpec::sse(tool_call_events(&[(
                "call-get",
                "hue_get_light",
                r#"{"id":"light-a"}"#,
            )]))
        }
        _ => ResponseSpec::sse(text_events("Cached update.")),
    });
    let config = write_config(&temp, model.base_url());
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
        "Read updated state".to_owned(),
    ];
    let output = run_binary(&args, None, &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("Cached update."), "{stdout}");
    assert_eq!(stdout.matches("Cached update.").count(), 1, "{stdout}");
    assert!(stdout.contains("[hue_get_light]"), "{stdout}");
    assert!(stdout.contains("[stats] assistant step=1"), "{stdout}");
    assert!(!stdout.contains("[stats] summary"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));

    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let results = tool_envelopes(&requests[1]);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[0]["result"]["source"], "cache");
    assert!(results[0]["result"]["as_of"].is_string());
    assert_eq!(results[0]["result"]["light"]["on"]["on"], true);
    assert_eq!(results[0]["result"]["light"]["dimming"]["brightness"], 10.0);
    assert_eq!(
        bridge
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-a"),
        0
    );
    assert!(bridge.state.stream_connects() >= 1);
    let log_contents = std::fs::read_to_string(&log_path).expect("state log");
    let records = parse_state_log(&log_path);
    let actions = assert_state_log_records(&records);
    assert_eq!(actions[0], "session_started");
    assert_eq!(actions[1], "seed_started");
    assert!(actions.iter().any(|action| action == "event_received"));
    assert!(!actions.iter().any(|action| action == "live_fetch_started"));
    let event = records
        .iter()
        .find(|record| record["action"] == "event_received")
        .expect("event_received record");
    let delta = &event["delta"]["resources"]["light/light-a"];
    assert!(delta.get("before").is_some());
    assert!(delta.get("after").is_some());
    assert_eq!(delta["after"]["on"]["on"], true);
    assert_eq!(delta["after"]["dimming"]["brightness"], 10.0);
    assert_no_secrets(&output, &log_contents);
}

#[test]
fn live_fallback_fetches_when_event_stream_is_unavailable() {
    let temp = TempDir::new("live-fallback");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    bridge.state.set_reject_stream();
    let bridge_state = bridge.state.clone();
    let log_path = temp.path().join("state.jsonl");
    let model = MockModel::start(move |index, _| match index {
        0 => {
            wait_until(
                "event stream request to be rejected",
                Duration::from_secs(5),
                || bridge_state.count_requests("GET", "/eventstream/clip/v2") >= 1,
            );
            bridge_state.add_resource(light_json("light-a", "Alpha Lamp", true, 55.0));
            ResponseSpec::sse(tool_call_events(&[(
                "call-get",
                "hue_get_light",
                r#"{"id":"light-a"}"#,
            )]))
        }
        _ => ResponseSpec::sse(text_events("Live fetch complete.")),
    });
    let config = write_config(&temp, model.base_url());
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
        "Read live state".to_owned(),
    ];
    let output = run_binary(&args, None, &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("Live fetch complete."), "{stdout}");
    assert_eq!(stdout.matches("Live fetch complete.").count(), 1, "{stdout}");
    assert!(stdout.contains("[hue_get_light]"), "{stdout}");
    assert!(stdout.contains("[stats] assistant step=1"), "{stdout}");
    assert!(!stdout.contains("[stats] summary"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));

    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let results = tool_envelopes(&requests[1]);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[0]["result"]["source"], "live");
    assert!(results[0]["result"]["as_of"].is_string());
    assert_eq!(results[0]["result"]["light"]["on"]["on"], true);
    assert_eq!(results[0]["result"]["light"]["dimming"]["brightness"], 55.0);
    assert!(
        bridge
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-a")
            >= 1
    );
    assert!(bridge
        .state
        .count_requests("GET", "/eventstream/clip/v2")
        >= 1);
    assert_eq!(bridge.state.stream_connects(), 0);
    let log_contents = std::fs::read_to_string(&log_path).expect("state log");
    let records = parse_state_log(&log_path);
    let actions = assert_state_log_records(&records);
    assert_eq!(actions[0], "session_started");
    assert_eq!(actions[1], "seed_started");
    assert!(!actions.iter().any(|action| action == "listener_connected"));
    assert!(actions.iter().any(|action| action == "live_fetch_started"));
    assert!(actions.iter().any(|action| action == "live_fetch_succeeded"));
    let started = records
        .iter()
        .find(|record| record["action"] == "live_fetch_started")
        .expect("live_fetch_started record");
    assert_eq!(
        started["delta"]["fetches"]["light/light-a"],
        json!({"after": {"state": "loading"}})
    );
    let succeeded = records
        .iter()
        .find(|record| record["action"] == "live_fetch_succeeded")
        .expect("live_fetch_succeeded record");
    assert_eq!(
        succeeded["delta"]["resources"]["light/light-a"]["after"]["dimming"]["brightness"],
        55.0
    );
    assert_no_secrets(&output, &log_contents);
}

#[test]
fn mutation_failure_returns_error_envelope_and_preserves_cache() {
    let temp = TempDir::new("mutation-failure");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    bridge.state.fail_next_puts(1);
    let model = MockModel::start(|index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[(
            "call-set",
            "hue_set_light",
            r#"{"id":"light-a","state":{"on":{"on":true}}}"#,
        )])),
        1 => ResponseSpec::sse(tool_call_events(&[(
            "call-get",
            "hue_get_light",
            r#"{"id":"light-a"}"#,
        )])),
        _ => ResponseSpec::sse(text_events("Handled failure.")),
    });
    let config = write_config(&temp, model.base_url());
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
        "Turn on Alpha".to_owned(),
    ];
    let output = run_binary(&args, None, &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("Handled failure."), "{stdout}");
    assert_eq!(stdout.matches("Handled failure.").count(), 1, "{stdout}");
    assert!(stdout.contains("[hue_set_light]"), "{stdout}");
    assert!(stdout.contains("[hue_get_light]"), "{stdout}");
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("[stats] tool step=")
                && line.contains("hue_set_light")
                && line.ends_with(" error")),
        "{stdout}"
    );
    assert!(!stdout.contains("[stats] summary"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    let failed = tool_envelopes(&requests[1]);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["ok"], false);
    assert_eq!(failed[0]["error"]["category"], "http");
    assert!(failed[0]["error"]["message"]
        .as_str()
        .expect("message")
        .contains("400"));
    let after = tool_envelopes(&requests[2]);
    assert_eq!(after.len(), 2);
    let last = after.last().expect("light result");
    assert_eq!(last["ok"], true);
    assert_eq!(last["result"]["light"]["on"]["on"], false);
    assert_eq!(last["result"]["light"]["dimming"]["brightness"], 20.0);
    assert_eq!(
        bridge
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-a"),
        1
    );
    let log_contents = std::fs::read_to_string(&log_path).expect("state log");
    let records = parse_state_log(&log_path);
    let actions = assert_state_log_records(&records);
    assert_eq!(actions[0], "session_started");
    assert_eq!(actions[1], "seed_started");
    assert!(!actions.iter().any(|action| action == "set_applied"));
    let seed = records
        .iter()
        .find(|record| record["action"] == "seed_started")
        .expect("seed_started record");
    assert_eq!(
        seed["delta"]["state"]["seed_status"],
        json!({"before": {"state": "idle"}, "after": {"state": "loading"}})
    );
    assert_no_secrets(&output, &log_contents);
}

#[test]
fn repl_missing_light_reports_not_found_and_continues() {
    let temp = TempDir::new("missing-light");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let model = MockModel::start(|index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[(
            "call-get",
            "hue_get_light",
            r#"{"id":"light-missing"}"#,
        )])),
        1 => ResponseSpec::sse(text_events("Not found.")),
        _ => ResponseSpec::sse(text_events("Still here.")),
    });
    let config = write_config(&temp, model.base_url());
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
    ];
    let output = run_binary(
        &args,
        Some("Look up missing\nSay still here\n/exit\n"),
        &envs,
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("Not found."), "{stdout}");
    assert!(stdout.contains("Still here."), "{stdout}");
    assert_eq!(stdout.matches("Not found.").count(), 1, "{stdout}");
    assert_eq!(stdout.matches("Still here.").count(), 1, "{stdout}");
    assert!(stdout.contains("[hue_get_light]"), "{stdout}");
    assert!(stdout.contains("[I]> "), "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=2 assistant_steps=3 tool_calls=1"), "{stdout}");
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("[stats] tool step=")
                && line.contains("hue_get_light")
                && line.ends_with(" error")),
        "{stdout}"
    );
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    let failed = tool_envelopes(&requests[1]);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["ok"], false);
    assert_eq!(failed[0]["error"]["category"], "not_found");
    let second_turn = requests[2].messages();
    assert!(second_turn
        .iter()
        .any(|message| message["role"] == "assistant" && message["content"] == "Not found."));
    assert_eq!(
        second_turn.last().expect("last message")["content"],
        "Say still here"
    );
    let log_contents = std::fs::read_to_string(&log_path).expect("state log");
    let records = parse_state_log(&log_path);
    let actions = assert_state_log_records(&records);
    assert_eq!(actions[0], "session_started");
    assert_eq!(actions[1], "seed_started");
    let failed = records
        .iter()
        .find(|record| record["action"] == "live_fetch_failed")
        .expect("live_fetch_failed record");
    assert_eq!(
        failed["delta"]["fetches"]["light/light-missing"]["before"],
        json!({"state": "loading"})
    );
    assert_eq!(
        failed["delta"]["fetches"]["light/light-missing"]["after"]["state"],
        "failed"
    );
    assert_no_secrets(&output, &log_contents);
}

#[test]
fn scheduled_tools_create_list_cancel_persist_and_never_fire() {
    let temp = TempDir::new("scheduled-tools");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);

    let create_model = MockModel::start(|index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[(
            "call-set-at",
            "hue_set_at",
            r#"{"targets":[{"target":{"id":"light-a"},"state":{"on":{"on":true},"dimming":{"brightness":65}}}],"delay_ms":3600000,"request_id":"req-e2e-schedule-1"}"#,
        )])),
        _ => ResponseSpec::sse(text_events("Scheduled.")),
    });
    let create_config = write_config(&temp, create_model.base_url());
    let create_args = vec![
        "--config".to_owned(),
        create_config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
        "Turn on Alpha later".to_owned(),
    ];
    let output = run_binary(&create_args, None, &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let create_stdout = stdout_text(&output);
    assert!(create_stdout.contains("Scheduled."), "{create_stdout}");
    assert!(create_stdout.contains("[hue_set_at]"), "{create_stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));
    let create_requests = create_model.requests();
    assert_eq!(create_requests.len(), 2);
    let first_messages = create_requests[0].messages();
    let first_snapshot = first_messages[1]["content"]
        .as_str()
        .expect("snapshot");
    assert!(first_snapshot.starts_with("Lights:\n"));
    assert!(first_snapshot.contains("Alpha Lamp"));
    assert!(first_snapshot.contains("\nGroups:\n"));
    assert!(first_snapshot.contains("Living Room"));
    assert!(!first_snapshot.contains("scheduler"));
    let created_results = tool_envelopes(&create_requests[1]);
    assert_eq!(created_results.len(), 1);
    assert_eq!(created_results[0]["ok"], true);
    let created = &created_results[0]["result"];
    assert_eq!(created["created"], true);
    assert_eq!(created["job_id"], "job-000000000001");
    assert_eq!(created["request_id"], "req-e2e-schedule-1");
    assert_eq!(created["status"], "pending");
    assert_eq!(
        created["trigger"],
        json!({"type": "delay", "delay_ms": 3600000})
    );
    assert_eq!(created["bridge_time_zone"], "UTC");
    assert_eq!(
        created["scheduled_at_ms"].as_u64().expect("scheduled at")
            - created["bridge_time_ms"].as_u64().expect("bridge time"),
        3600000
    );
    assert_eq!(created["pre_state"]["light-a"]["on"]["on"], false);
    assert_eq!(
        bridge
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-a"),
        0
    );
    let store_path = data_dir.join("hue-lights").join("scheduler.json");
    let store_text = std::fs::read_to_string(&store_path).expect("scheduler store");
    assert!(store_text.contains("req-e2e-schedule-1"), "{store_text}");
    assert!(store_text.contains("job-000000000001"), "{store_text}");
    assert!(
        !store_text.contains(MODEL_TOKEN) && !store_text.contains(APP_KEY),
        "{store_text}"
    );

    let list_model = MockModel::start(|index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[(
            "call-list",
            "hue_list_scheduled",
            "{}",
        )])),
        1 => ResponseSpec::sse(tool_call_events(&[(
            "call-cancel",
            "hue_cancel_scheduled",
            r#"{"job_id":"job-000000000001"}"#,
        )])),
        2 => ResponseSpec::sse(tool_call_events(&[(
            "call-list-detail",
            "hue_list_scheduled",
            r#"{"detail":true}"#,
        )])),
        _ => ResponseSpec::sse(text_events("Cancelled.")),
    });
    let list_config = write_config(&temp, list_model.base_url());
    let list_args = vec![
        "--config".to_owned(),
        list_config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
        "List and cancel".to_owned(),
    ];
    let output = run_binary(&list_args, None, &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let list_stdout = stdout_text(&output);
    assert!(list_stdout.contains("Cancelled."), "{list_stdout}");
    assert!(list_stdout.contains("[hue_list_scheduled]"), "{list_stdout}");
    assert!(list_stdout.contains("[hue_cancel_scheduled]"), "{list_stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));
    let requests = list_model.requests();
    assert_eq!(requests.len(), 4);
    let listed = tool_envelopes(&requests[1]);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["ok"], true);
    assert_eq!(listed[0]["result"]["detail"], false);
    let jobs = listed[0]["result"]["jobs"].as_array().expect("jobs");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["job_id"], "job-000000000001");
    assert_eq!(jobs[0]["request_id"], "req-e2e-schedule-1");
    assert_eq!(jobs[0]["status"], "pending");

    let cancelled_results = tool_envelopes(&requests[2]);
    assert_eq!(cancelled_results.len(), 2);
    let cancelled = cancelled_results.last().expect("cancel result");
    assert_eq!(cancelled["ok"], true);
    assert_eq!(cancelled["result"]["job_id"], "job-000000000001");
    assert_eq!(
        cancelled["result"]["cancelled_job_ids"],
        json!(["job-000000000001"])
    );
    assert_eq!(cancelled["result"]["cascade_cancelled_ids"], json!([]));
    assert_eq!(
        cancelled["result"]["cancelled_jobs"][0]["status"],
        "cancelled"
    );

    let detailed_results = tool_envelopes(&requests[3]);
    assert_eq!(detailed_results.len(), 3);
    let detailed = detailed_results.last().expect("detail result");
    assert_eq!(detailed["ok"], true);
    assert_eq!(detailed["result"]["detail"], true);
    let detailed_jobs = detailed["result"]["jobs"]
        .as_array()
        .expect("detailed jobs");
    assert_eq!(detailed_jobs.len(), 1);
    assert_eq!(detailed_jobs[0]["job_id"], "job-000000000001");
    assert_eq!(detailed_jobs[0]["status"], "cancelled");
    assert!(detailed_jobs[0]["write_spec"].is_object());
    assert!(detailed_jobs[0]["pre_state"].is_object());
    assert_eq!(
        bridge
            .state
            .requests()
            .iter()
            .filter(|request| request.method == "PUT")
            .count(),
        0
    );
    let store_text = std::fs::read_to_string(&store_path).expect("scheduler store");
    assert!(store_text.contains("cancelled"), "{store_text}");
    assert!(
        !store_text.contains(MODEL_TOKEN) && !store_text.contains(APP_KEY),
        "{store_text}"
    );
    let log_contents = std::fs::read_to_string(&log_path).expect("state log");
    assert_no_secrets(&output, &log_contents);
}

#[test]
fn scheduler_notification_delivers_through_binary_and_lists_terminal_detail() {
    let temp = TempDir::new("scheduler-notify-binary");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let (job_id, notification_id) = seed_e2e_scheduler_notification(
        &data_dir,
        1_000,
        2_000,
        "req-e2e-notify-1",
        &format!("Scheduled notification token {MODEL_TOKEN} key {APP_KEY}"),
        json!({"detail": format!("token {MODEL_TOKEN} key {APP_KEY}")}),
    );
    let model = MockModel::start(|index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[(
            "call-list-detail",
            "hue_list_scheduled",
            r#"{"detail":true}"#,
        )])),
        _ => ResponseSpec::sse(text_events("Notification handled.")),
    });
    let config = write_config(&temp, model.base_url());
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
    ];
    let output = run_binary(&args, None, &envs);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_text(&output)
    );
    let stdout = stdout_text(&output);
    let stderr = stderr_text(&output);
    assert!(stdout.contains("Notification handled."), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let synthetic = requests[0]
        .messages()
        .iter()
        .filter_map(|message| message["content"].as_str())
        .find(|content| {
            content.contains(
                "[synthetic_event origin=\"external\" source=\"hue-scheduler\" kind=\"scheduled_job_terminal\"",
            )
        })
        .expect("synthetic event content")
        .to_owned();
    assert!(synthetic.contains(&notification_id), "{synthetic}");
    assert!(synthetic.contains(&job_id), "{synthetic}");
    assert!(synthetic.contains("[REDACTED]"), "{synthetic}");
    assert_no_secret("synthetic event", &synthetic, MODEL_TOKEN);
    assert_no_secret("synthetic event", &synthetic, APP_KEY);
    for request in &requests {
        let body = String::from_utf8_lossy(&request.body);
        assert_no_secret("model request", &body, MODEL_TOKEN);
        assert_no_secret("model request", &body, APP_KEY);
    }
    let detailed_results = tool_envelopes(&requests[1]);
    assert_eq!(detailed_results.len(), 1);
    assert_eq!(detailed_results[0]["ok"], true);
    let result = &detailed_results[0]["result"];
    assert_eq!(result["detail"], true);
    let jobs = result["jobs"].as_array().expect("jobs");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["job_id"], job_id);
    assert_eq!(jobs[0]["status"], "fired");
    assert!(jobs[0]["write_spec"].is_object());
    assert!(jobs[0]["terminal_result"].is_object());
    let data = SchedulerStore::new(data_dir.join("hue-lights").join("scheduler.json"))
        .load()
        .expect("load scheduler store");
    let notification = data
        .notifications()
        .iter()
        .find(|notification| notification.notification_id() == notification_id)
        .expect("notification");
    assert!(notification.is_delivered());
    let log_contents = std::fs::read_to_string(&log_path).expect("state log");
    assert_no_secrets(&output, &log_contents);
}

#[test]
fn batch_of_three_notifications_renders_plain_blocks_oldest_first_and_injects_in_one_step() {
    let temp = TempDir::new("notify-batch");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let (job_one, notification_one) = seed_e2e_scheduler_notification(
        &data_dir,
        1_000,
        2_000,
        "req-e2e-batch-1",
        &format!("First batch notice token {MODEL_TOKEN} key {APP_KEY}"),
        json!({"detail": format!("token {MODEL_TOKEN} key {APP_KEY}")}),
    );
    let (job_two, notification_two) = seed_e2e_scheduler_notification(
        &data_dir,
        3_000,
        4_000,
        "req-e2e-batch-2",
        "Second batch notice.",
        json!({"detail": "second"}),
    );
    let (job_three, notification_three) = seed_e2e_scheduler_notification(
        &data_dir,
        5_000,
        6_000,
        "req-e2e-batch-3",
        "Third batch notice.",
        json!({"detail": "third"}),
    );
    let model = MockModel::start(|_, _| ResponseSpec::sse(text_events("Batch handled.")));
    let config = write_colored_config(&temp, model.base_url());
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
    ];
    let output = run_binary(&args, None, &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("Batch handled."), "{stdout}");
    assert_eq!(stdout.matches("Batch handled.").count(), 1, "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);
    let first_banner = stdout
        .find("[notification] First batch notice token [REDACTED] key [REDACTED]")
        .expect("first banner");
    let second_banner = stdout
        .find("[notification] Second batch notice.")
        .expect("second banner");
    let third_banner = stdout
        .find("[notification] Third batch notice.")
        .expect("third banner");
    assert!(first_banner < second_banner && second_banner < third_banner, "{stdout}");
    assert!(stdout.contains("\u{00b7} 1970-01-01T00:00:02.000Z"), "{stdout}");
    assert!(stdout.contains("\u{00b7} 1970-01-01T00:00:04.000Z"), "{stdout}");
    assert!(stdout.contains("\u{00b7} 1970-01-01T00:00:06.000Z"), "{stdout}");
    let frames = plain_notification_frames(&stdout);
    assert_eq!(frames.len(), 3, "{stdout}");
    assert_eq!(frames[0]["id"], json!(notification_one));
    assert_eq!(frames[1]["id"], json!(notification_two));
    assert_eq!(frames[2]["id"], json!(notification_three));
    for frame in &frames {
        assert_eq!(frame["source"], json!("hue-scheduler"));
        assert_eq!(frame["kind"], json!("scheduled_job_terminal"));
        assert!(frame["metadata"]["completed_at"].is_string(), "{frame}");
    }
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    let synthetic = synthetic_messages(&requests[0]);
    assert_eq!(synthetic.len(), 3, "{synthetic:?}");
    assert!(synthetic[0].contains(&notification_one), "{synthetic:?}");
    assert!(synthetic[0].contains(&job_one), "{synthetic:?}");
    assert!(synthetic[0].contains("First batch notice"), "{synthetic:?}");
    assert!(synthetic[1].contains(&notification_two), "{synthetic:?}");
    assert!(synthetic[1].contains(&job_two), "{synthetic:?}");
    assert!(synthetic[2].contains(&notification_three), "{synthetic:?}");
    assert!(synthetic[2].contains(&job_three), "{synthetic:?}");
    let body = String::from_utf8_lossy(&requests[0].body);
    assert_no_secret("model request", &body, MODEL_TOKEN);
    assert_no_secret("model request", &body, APP_KEY);
    assert!(!body.contains(APP_KEY), "{body}");
    let data = SchedulerStore::new(data_dir.join("hue-lights").join("scheduler.json"))
        .load()
        .expect("load scheduler store");
    for notification_id in [&notification_one, &notification_two, &notification_three] {
        let notification = data
            .notifications()
            .iter()
            .find(|notification| notification.notification_id() == notification_id)
            .expect("notification retained");
        assert!(notification.is_delivered(), "{notification_id}");
    }
}

#[test]
fn mid_turn_notification_prints_and_injects_at_next_safe_step() {
    let temp = TempDir::new("notify-mid-turn");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let job_id = seed_e2e_terminal_job(&data_dir, 1_000, 2_000, "req-e2e-mid-turn");
    let notification_id = notification_id_for_job(&job_id);
    let store_root = data_dir.clone();
    let job_for_handler = job_id.clone();
    let model = MockModel::start(move |index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[(
            "call-list-1",
            "hue_list_scheduled",
            "{}",
        )])),
        1 => {
            admit_e2e_scheduler_notification(
                &store_root,
                &job_for_handler,
                4_000,
                "req-e2e-mid-turn",
                "Mid-turn arrival notice.",
                json!({"detail": "mid-turn"}),
            );
            ResponseSpec::sse(text_and_tool_call_events(
                "Step two text.",
                &[("call-list-2", "hue_list_scheduled", "{}")],
            ))
        }
        _ => ResponseSpec::sse(text_events("Mid-turn handled.")),
    });
    let config = write_config(&temp, model.base_url());
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
    ];
    let output = run_binary(&args, Some("inspect\n"), &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));
    assert!(stdout.contains("Step two text."), "{stdout}");
    assert_eq!(stdout.matches("Step two text.").count(), 1, "{stdout}");
    assert!(stdout.contains("Mid-turn handled."), "{stdout}");
    let step_two_at = stdout.find("Step two text.").expect("step two text");
    let banner_at = stdout
        .find("[notification] Mid-turn arrival notice.")
        .expect("mid-turn banner");
    let answer_at = stdout.find("Mid-turn handled.").expect("answer");
    assert!(step_two_at < banner_at && banner_at < answer_at, "{stdout}");
    let frames = plain_notification_frames(&stdout);
    assert_eq!(frames.len(), 1, "{stdout}");
    assert_eq!(frames[0]["id"], json!(notification_id));
    assert!(stdout.contains("\u{00b7} 1970-01-01T00:00:04.000Z"), "{stdout}");
    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    assert!(synthetic_messages(&requests[0]).is_empty());
    assert!(synthetic_messages(&requests[1]).is_empty());
    let synthetic = synthetic_messages(&requests[2]);
    assert_eq!(synthetic.len(), 1, "{synthetic:?}");
    assert!(synthetic[0].contains(&notification_id), "{synthetic:?}");
    assert!(synthetic[0].contains(&job_id), "{synthetic:?}");
    assert!(synthetic[0].contains("Mid-turn arrival notice."), "{synthetic:?}");
    let data = SchedulerStore::new(data_dir.join("hue-lights").join("scheduler.json"))
        .load()
        .expect("load scheduler store");
    let notification = data
        .notifications()
        .iter()
        .find(|notification| notification.notification_id() == notification_id)
        .expect("notification");
    assert!(notification.is_delivered());
}

#[test]
fn pending_user_prompt_and_notifications_share_one_model_step() {
    let temp = TempDir::new("notify-shared-step");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let (_, notification_one) = seed_e2e_scheduler_notification(
        &data_dir,
        1_000,
        2_000,
        "req-e2e-shared-1",
        "Shared step notice one.",
        json!({}),
    );
    let (_, notification_two) = seed_e2e_scheduler_notification(
        &data_dir,
        3_000,
        4_000,
        "req-e2e-shared-2",
        "Shared step notice two.",
        json!({}),
    );
    let model = MockModel::start(|_, _| ResponseSpec::sse(text_events("Shared step handled.")));
    let config = write_config(&temp, model.base_url());
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
    ];
    let output = run_binary(&args, Some("hello shared\n"), &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("[I]> "), "{stdout}");
    assert!(stdout.contains("Shared step handled."), "{stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));
    assert_eq!(plain_notification_frames(&stdout).len(), 2, "{stdout}");
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    let messages = requests[0].messages();
    assert!(
        messages
            .iter()
            .any(|message| message["role"] == "user" && message["content"] == "hello shared"),
        "{messages:?}"
    );
    let synthetic = synthetic_messages(&requests[0]);
    assert_eq!(synthetic.len(), 2, "{synthetic:?}");
    assert!(synthetic[0].contains(&notification_one), "{synthetic:?}");
    assert!(synthetic[1].contains(&notification_two), "{synthetic:?}");
    let data = SchedulerStore::new(data_dir.join("hue-lights").join("scheduler.json"))
        .load()
        .expect("load scheduler store");
    for notification_id in [&notification_one, &notification_two] {
        let notification = data
            .notifications()
            .iter()
            .find(|notification| notification.notification_id() == notification_id)
            .expect("notification");
        assert!(notification.is_delivered());
    }
}

#[test]
fn failed_notification_step_retains_messages_without_duplicates_and_acks_later() {
    let temp = TempDir::new("notify-failed-step");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let (_, notification_one) = seed_e2e_scheduler_notification(
        &data_dir,
        1_000,
        2_000,
        "req-e2e-retry-1",
        "Retained notice one.",
        json!({}),
    );
    let (_, notification_two) = seed_e2e_scheduler_notification(
        &data_dir,
        3_000,
        4_000,
        "req-e2e-retry-2",
        "Retained notice two.",
        json!({}),
    );
    let model = MockModel::start(|index, _| match index {
        0 => ResponseSpec::status(
            "500 Internal Server Error",
            json!({"error": "upstream unavailable"}),
        ),
        _ => ResponseSpec::sse(text_events("Recovered after failure.")),
    });
    let config = write_config(&temp, model.base_url());
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
    ];
    let output = run_binary(&args, Some("first\nsecond\n"), &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    let stderr = stderr_text(&output);
    assert!(stderr.contains("HTTP 500"), "{stderr}");
    assert!(stdout.contains("Recovered after failure."), "{stdout}");
    assert_eq!(stdout.matches("Recovered after failure.").count(), 1, "{stdout}");
    assert_eq!(plain_notification_frames(&stdout).len(), 2, "{stdout}");
    assert_eq!(
        stdout.matches("[notification] Retained notice one.").count(),
        1,
        "{stdout}"
    );
    assert_eq!(
        stdout.matches("[notification] Retained notice two.").count(),
        1,
        "{stdout}"
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let first_batch = synthetic_messages(&requests[0]);
    assert_eq!(first_batch.len(), 2, "{first_batch:?}");
    assert!(first_batch[0].contains(&notification_one), "{first_batch:?}");
    assert!(first_batch[1].contains(&notification_two), "{first_batch:?}");
    let second_batch = synthetic_messages(&requests[1]);
    assert_eq!(second_batch.len(), 2, "{second_batch:?}");
    assert!(second_batch[0].contains(&notification_one), "{second_batch:?}");
    assert!(second_batch[1].contains(&notification_two), "{second_batch:?}");
    let second_messages = requests[1].messages();
    assert!(
        second_messages
            .iter()
            .any(|message| message["role"] == "user" && message["content"] == "second"),
        "{second_messages:?}"
    );
    let data = SchedulerStore::new(data_dir.join("hue-lights").join("scheduler.json"))
        .load()
        .expect("load scheduler store");
    for notification_id in [&notification_one, &notification_two] {
        let notification = data
            .notifications()
            .iter()
            .find(|notification| notification.notification_id() == notification_id)
            .expect("notification");
        assert!(notification.is_delivered(), "{notification_id}");
    }
}

#[test]
fn one_shot_mode_never_displays_or_delivers_notifications() {
    let temp = TempDir::new("notify-one-shot");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = bridge_env(&fingerprint, &log_text, &data_text);
    let (_, notification_id) = seed_e2e_scheduler_notification(
        &data_dir,
        1_000,
        2_000,
        "req-e2e-one-shot",
        "One-shot hidden notice.",
        json!({}),
    );
    let model = MockModel::start(|_, _| ResponseSpec::sse(text_events("One shot answer.")));
    let config = write_config(&temp, model.base_url());
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
        "One shot prompt".to_owned(),
    ];
    let output = run_binary(&args, None, &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("One shot answer."), "{stdout}");
    assert!(!stdout.contains("[notification]"), "{stdout}");
    assert!(!stdout.contains("\"id\":\"notification-"), "{stdout}");
    assert!(stderr_text(&output).is_empty(), "{}", stderr_text(&output));
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    assert!(synthetic_messages(&requests[0]).is_empty());
    let data = SchedulerStore::new(data_dir.join("hue-lights").join("scheduler.json"))
        .load()
        .expect("load scheduler store");
    let notification = data
        .notifications()
        .iter()
        .find(|notification| notification.notification_id() == notification_id)
        .expect("notification");
    assert!(!notification.is_delivered());
}

#[test]
fn tty_notification_block_uses_configured_notification_color() {
    let temp = TempDir::new("notify-color-tty");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let bridge = TestBridge::start(e2e_resources());
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let mut envs = bridge_env(&fingerprint, &log_text, &data_text);
    envs.push(("TERM", "xterm-256color"));
    let (_, notification_id) = seed_e2e_scheduler_notification(
        &data_dir,
        1_000,
        2_000,
        "req-e2e-color",
        &format!("Colored e2e notice token {MODEL_TOKEN} key {APP_KEY}"),
        json!({"detail": format!("token {MODEL_TOKEN}")}),
    );
    let model = MockModel::start(|_, _| ResponseSpec::sse(text_events("Color handled.")));
    let config = write_colored_config(&temp, model.base_url());
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
    ];
    let Some(mut pty) = PtySession::spawn(&args, &envs) else {
        eprintln!("environment-blocked: PTY creation is not available");
        return;
    };
    pty.read_until(Duration::from_secs(10), "colored notification answer", |text| {
        text.contains("Color handled.")
    });
    pty.read_until(Duration::from_secs(10), "prompt after notification", |text| {
        text.rsplit_once("Color handled.")
            .map(|(_, tail)| tail.contains("[I]> "))
            .unwrap_or(false)
    });
    pty.write_all(b"/exit\r");
    let code = pty.wait_exit(Duration::from_secs(10));
    let output = pty.output();
    assert_eq!(code, 0, "{output}");
    assert!(
        output.contains("\x1b[38;5;201m[notification] Colored e2e notice token [REDACTED] key [REDACTED]"),
        "{output:?}"
    );
    assert!(
        output.contains("\x1b[38;5;201m{\"id\":\"notification-"),
        "{output:?}"
    );
    assert!(
        output.contains("\u{00b7} 1970-01-01T00:00:02.000Z\x1b[0m"),
        "{output:?}"
    );
    assert!(pty.restored(), "terminal was not restored");
    assert_no_secret("pty output", &output, MODEL_TOKEN);
    assert_no_secret("pty output", &output, APP_KEY);
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    let synthetic = synthetic_messages(&requests[0]);
    assert_eq!(synthetic.len(), 1, "{synthetic:?}");
    assert!(synthetic[0].contains(&notification_id), "{synthetic:?}");
    let data = SchedulerStore::new(data_dir.join("hue-lights").join("scheduler.json"))
        .load()
        .expect("load scheduler store");
    let notification = data
        .notifications()
        .iter()
        .find(|notification| notification.notification_id() == notification_id)
        .expect("notification");
    assert!(notification.is_delivered());
}
