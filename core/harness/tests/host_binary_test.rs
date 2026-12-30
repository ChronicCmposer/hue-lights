use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Shutdown as SocketShutdown, TcpListener, TcpStream};
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use libhue::BridgeEndpoint;
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener as TokioTcpListener, TcpStream as TokioTcpStream};
use tokio_rustls::TlsAcceptor;

mod test_build_info {
    include!(env!("HOST_BUILD_INFO_RS"));
}

const SERVER_CERT_DER: &[u8] = include_bytes!("fixtures/tls/localhost-cert.der");
const SERVER_KEY_PKCS8_DER: &[u8] = include_bytes!("fixtures/tls/localhost-key.pkcs8.der");
const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";
const MODEL_TOKEN: &str = "binary-model-token";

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
            "hue-binary-test-{label}-{}-{id}",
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

fn elf_sections(bytes: &[u8]) -> Vec<String> {
    assert!(bytes.len() > 64, "ELF too small");
    assert_eq!(&bytes[..4], b"\x7fELF");
    assert_eq!(bytes[4], 2, "expected 64-bit ELF");
    assert_eq!(bytes[5], 1, "expected little-endian ELF");
    let section_offset = u64::from_le_bytes(bytes[40..48].try_into().expect("shoff"));
    let section_entry_size = u16::from_le_bytes(bytes[58..60].try_into().expect("shentsize")) as usize;
    let section_count = u16::from_le_bytes(bytes[60..62].try_into().expect("shnum")) as usize;
    let string_section_index =
        u16::from_le_bytes(bytes[62..64].try_into().expect("shstrndx")) as usize;
    assert!(section_offset > 0, "missing section header table");
    assert!(section_count > 0 && string_section_index < section_count);
    let section_offset = section_offset as usize;
    let section_header = |index: usize| -> &[u8] {
        let start = section_offset + index * section_entry_size;
        &bytes[start..start + section_entry_size]
    };
    let string_section = section_header(string_section_index);
    let string_table_offset =
        u64::from_le_bytes(string_section[24..32].try_into().expect("sh_offset")) as usize;
    let string_table_size =
        u64::from_le_bytes(string_section[32..40].try_into().expect("sh_size")) as usize;
    let string_table = &bytes[string_table_offset..string_table_offset + string_table_size];
    let mut names = Vec::new();
    for index in 0..section_count {
        let header = section_header(index);
        let name_offset =
            u32::from_le_bytes(header[0..4].try_into().expect("sh_name")) as usize;
        let end = string_table[name_offset..]
            .iter()
            .position(|byte| *byte == 0)
            .map(|length| name_offset + length)
            .unwrap_or(string_table.len());
        names.push(String::from_utf8_lossy(&string_table[name_offset..end]).into_owned());
    }
    names
}

#[test]
fn binary_is_stripped_and_reports_build_metadata() {
    let bytes = std::fs::read(binary_path()).expect("read binary");
    assert_eq!(&bytes[..4], b"\x7fELF");
    let sections = elf_sections(&bytes);
    assert!(
        !sections.iter().any(|name| name.starts_with(".debug")),
        "debug sections present: {sections:?}"
    );
    assert!(
        !sections
            .iter()
            .any(|name| name == ".symtab" || name == ".strtab"),
        "symbol tables present: {sections:?}"
    );

    let output = run_binary(&["--version".to_owned()], None, &[]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        stdout_text(&output),
        format!(
            "hue-harness {} ({})\n",
            test_build_info::VERSION,
            test_build_info::COMMIT
        )
    );
    assert!(stderr_text(&output).is_empty());
    assert!(
        !test_build_info::VERSION.is_empty() && !test_build_info::COMMIT.is_empty(),
        "build metadata must be stamped"
    );

    let help = run_binary(&["--help".to_owned()], None, &[]);
    assert_eq!(help.status.code(), Some(0));
    let help_text = stdout_text(&help);
    assert!(help_text.contains("usage: hue-harness"));
    assert!(help_text.contains("--config <path>"));
    assert!(help_text.contains("--bridge <host[:port]>"));
    assert!(stderr_text(&help).is_empty());
}

#[test]
fn binary_argument_errors_and_missing_config_exit_with_documented_codes() {
    let unknown = run_binary(&["--unknown".to_owned()], None, &[]);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(stdout_text(&unknown).is_empty());
    assert!(stderr_text(&unknown).contains("unknown argument: --unknown"));
    assert!(stderr_text(&unknown).contains("usage: hue-harness"));

    let missing_value = run_binary(&["--config".to_owned()], None, &[]);
    assert_eq!(missing_value.status.code(), Some(2));
    assert!(stdout_text(&missing_value).is_empty());
    assert!(stderr_text(&missing_value).contains("--config requires a path"));

    let temp = TempDir::new("missing-config");
    let config_path = temp.path().join("absent.json");
    let output = run_binary(
        &[
            "--config".to_owned(),
            config_path.display().to_string(),
        ],
        None,
        &[],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_text(&output).is_empty());
    let stderr = stderr_text(&output);
    assert!(stderr.contains("startup failed"));
    assert!(stderr.contains("config file"));
    assert!(stderr.contains("does not exist"));
    assert!(!config_path.exists());

    let bootstrap_home = TempDir::new("bootstrap-home");
    let home_text = bootstrap_home.path().to_string_lossy().into_owned();
    let output = run_binary(&[], None, &[("HOME", &home_text)]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_text(&output).is_empty());
    let stderr = stderr_text(&output);
    assert!(stderr.contains("startup failed"));
    assert!(stderr.contains("hue-lights"));
    assert!(stderr.contains("config.json"));
    assert!(stderr.contains("not a terminal"));

    let output = run_binary(&[], None, &[]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_text(&output).is_empty());
    let stderr = stderr_text(&output);
    assert!(stderr.contains("cannot resolve config directory"));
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

fn read_request_body(stream: &mut TcpStream) -> Vec<u8> {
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
            return body;
        }
        match stream.read(&mut temp) {
            Ok(0) | Err(_) => return Vec::new(),
            Ok(read) => buffer.extend_from_slice(&temp[..read]),
        }
    }
}

struct MockOpenAi {
    base_url: String,
    requests: Arc<Mutex<Vec<Value>>>,
}

impl MockOpenAi {
    fn start() -> Self {
        Self::start_with(|_| {
            (
                200,
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Binary reply\"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                    .to_owned(),
            )
        })
    }

    fn start_with<H>(mut handler: H) -> Self
    where
        H: FnMut(usize) -> (u16, String) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let address = listener.local_addr().expect("local addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_thread = Arc::clone(&requests);
        thread::spawn(move || {
            let mut index = 0usize;
            loop {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let request_body = read_request_body(&mut stream);
                if let Ok(value) = serde_json::from_slice::<Value>(&request_body) {
                    requests_thread
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .push(value);
                }
                let (status, body) = handler(index);
                index += 1;
                let (status_line, content_type) = match status {
                    200 => ("200 OK", "text/event-stream"),
                    500 => ("500 Internal Server Error", "application/json"),
                    _ => ("400 Bad Request", "application/json"),
                };
                let head = format!(
                    "HTTP/1.1 {status_line}\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                if stream.write_all(head.as_bytes()).is_err() {
                    continue;
                }
                if stream.write_all(body.as_bytes()).is_err() {
                    continue;
                }
                let _ = stream.shutdown(SocketShutdown::Write);
            }
        });
        Self {
            base_url: format!("http://{address}"),
            requests,
        }
    }

    fn requests(&self) -> Vec<Value> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

}

struct BridgeState {
    resources: Vec<Value>,
    active_streams: Arc<AtomicUsize>,
}

struct ActiveStream {
    count: Arc<AtomicUsize>,
}

impl ActiveStream {
    fn enter(count: Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self { count }
    }
}

impl Drop for ActiveStream {
    fn drop(&mut self) {
        self.count.fetch_sub(1, Ordering::SeqCst);
    }
}

fn binary_resources() -> Vec<Value> {
    vec![
        json!({
            "id": "bridge-1",
            "type": "bridge",
            "id_v1": "/bridge/1",
            "owner": {"rid": "device-0", "rtype": "device"},
            "bridge_id": "001788fffe123456",
            "time_zone": {"time_zone": "UTC"}
        }),
        json!({
            "id": "light-a",
            "type": "light",
            "id_v1": "/lights/light-a",
            "owner": {"rid": "device-1", "rtype": "device"},
            "metadata": {"name": "Alpha Lamp", "archetype": "desk_lamp"},
            "on": {"on": true},
            "dimming": {"brightness": 50.0}
        }),
        json!({
            "id": "room-1",
            "type": "room",
            "id_v1": "/groups/room-1",
            "children": [{"rid": "light-a", "rtype": "light"}],
            "services": [],
            "metadata": {"name": "Living Room", "archetype": "living_room"}
        }),
        json!({
            "id": "grouped-room-1",
            "type": "grouped_light",
            "id_v1": "/groups/grouped-room-1",
            "owner": {"rid": "room-1", "rtype": "room"},
            "on": {"on": true},
            "dimming": {"brightness": 50.0}
        }),
    ]
}

struct MockBridge {
    endpoint: BridgeEndpoint,
    state: Arc<BridgeState>,
    stop: Arc<AtomicBool>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
}

impl MockBridge {
    fn start() -> Self {
        let state = Arc::new(BridgeState {
            resources: binary_resources(),
            active_streams: Arc::new(AtomicUsize::new(0)),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let (sender, receiver) = std::sync::mpsc::channel();
        let state_thread = Arc::clone(&state);
        let join = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("bridge runtime");
            runtime.block_on(async move {
                let listener = TokioTcpListener::bind("127.0.0.1:0").await.expect("bind");
                let address = listener.local_addr().expect("local addr");
                sender.send(address).expect("send address");
                let acceptor = bridge_acceptor();
                loop {
                    if stop_thread.load(Ordering::SeqCst) {
                        break;
                    }
                    match tokio::time::timeout(Duration::from_millis(20), listener.accept()).await {
                        Ok(Ok((socket, _))) => {
                            let acceptor = acceptor.clone();
                            let state = Arc::clone(&state_thread);
                            tokio::spawn(async move {
                                let _ = serve_bridge_connection(socket, acceptor, state).await;
                            });
                        }
                        Ok(Err(_)) => break,
                        Err(_) => continue,
                    }
                }
            });
        });
        let address = receiver.recv().expect("bridge address");
        let endpoint =
            BridgeEndpoint::parse(&format!("127.0.0.1:{}", address.port())).expect("endpoint");
        Self {
            endpoint,
            state,
            stop,
            join: Mutex::new(Some(join)),
        }
    }

    fn active_streams(&self) -> usize {
        self.state.active_streams.load(Ordering::SeqCst)
    }
}

impl Drop for MockBridge {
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
fn bridge_acceptor() -> TlsAcceptor {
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

async fn serve_bridge_connection(
    socket: TokioTcpStream,
    acceptor: TlsAcceptor,
    state: Arc<BridgeState>,
) -> io::Result<()> {
    let tls = acceptor.accept(socket).await?;
    let mut tls = tls;
    let mut buffer = Vec::new();
    let mut scratch = [0_u8; 1024];
    loop {
        if let Some(position) = buffer
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
        {
            let head = String::from_utf8_lossy(&buffer[..position]).to_string();
            let request_line = head.lines().next().unwrap_or_default();
            let mut parts = request_line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_owned();
            let target = parts.next().unwrap_or_default().to_owned();
            if method == "GET" && target == "/eventstream/clip/v2" {
                let _active = ActiveStream::enter(Arc::clone(&state.active_streams));
                let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
                tls.write_all(header.as_bytes()).await?;
                tls.flush().await?;
                let mut read_buffer = [0_u8; 64];
                loop {
                    match tls.read(&mut read_buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => continue,
                    }
                }
                return Ok(());
            }
            let (status, line, body) = if method == "GET" && target == "/clip/v2/resource" {
                (
                    200,
                    "OK",
                    BridgeState::envelope(&state.resources),
                )
            } else {
                (404, "Not Found", BridgeState::envelope(&[]))
            };
            let response = format!(
                "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                status,
                line,
                body.len()
            );
            tls.write_all(response.as_bytes()).await?;
            tls.write_all(body.as_bytes()).await?;
            tls.flush().await?;
            let _ = tls.shutdown().await;
            return Ok(());
        }
        let count = tls.read(&mut scratch).await?;
        if count == 0 {
            return Ok(());
        }
        buffer.extend_from_slice(&scratch[..count]);
    }
}

impl BridgeState {
    fn envelope(resources: &[Value]) -> String {
        json!({"errors": [], "data": resources}).to_string()
    }
}

fn write_binary_config(dir: &TempDir, base_url: &str) -> PathBuf {
    let path = dir.path().join("config.json");
    let document = json!({
        "apiToken": MODEL_TOKEN,
        "baseUrl": format!("{base_url}/v1"),
        "model": "deepseek-v4.1-flash",
        "systemPrompt": "SYSTEM_PROMPT_SENTINEL",
        "contextWindowTokens": 100000,
        "reservedOutputTokens": 1000,
        "safetyMarginTokens": 64,
        "maxToolOutputBytes": 16384,
        "maxToolRounds": 4
    });
    std::fs::write(&path, document.to_string()).expect("write config");
    path
}

fn write_binary_colored_config(dir: &TempDir, base_url: &str) -> PathBuf {
    let path = write_binary_config(dir, base_url);
    let mut document: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read config"))
            .expect("config JSON");
    document["textColor"] = json!("#000000");
    document["thinkingTextColor"] = json!("#ff0000");
    document["toolCallColor"] = json!("#0000ff");
    document["agentResponseColor"] = json!("#00ff00");
    std::fs::write(&path, document.to_string()).expect("write colored config");
    path
}

fn binary_env<'a>(
    fingerprint: &'a str,
    log_path: &'a str,
    data_dir: &'a str,
    home: Option<&'a str>,
) -> Vec<(&'a str, &'a str)> {
    let mut envs = vec![
        ("HUE_BRIDGE_CERT_SHA256", fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        ("HUE_STATE_LOG", log_path),
        ("XDG_DATA_HOME", data_dir),
    ];
    if let Some(home) = home {
        envs.push(("HOME", home));
    }
    envs
}

fn assert_no_secret(label: &str, text: &str, secret: &str) {
    assert!(
        !text.contains(secret),
        "{label} leaked secret {secret:?}: {text}"
    );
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
fn binary_one_shot_and_repl_use_loopback_services_and_inject_snapshot() {
    let temp = TempDir::new("binary-run");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let model = MockOpenAi::start();
    let bridge = MockBridge::start();
    let config = write_binary_config(&temp, &model.base_url);
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let envs = binary_env(&fingerprint, &log_text, &data_text, None);
    let base_args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
    ];

    let mut one_shot_args = base_args.clone();
    one_shot_args.push("Binary prompt".to_owned());
    let output = run_binary(&one_shot_args, None, &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("Binary reply"), "{stdout}");
    assert_eq!(stdout.matches("Binary reply").count(), 1, "{stdout}");
    assert!(stdout.contains("[stats] assistant step=1"), "{stdout}");
    assert!(!stdout.contains("[stats] summary"), "{stdout}");
    assert!(!stdout.contains("[I]> "), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr_text(&output).is_empty());
    assert!(!stdout.contains("Lights:"));
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    let tools = requests[0]["tools"].as_array().expect("tools");
    assert_model_tool_definitions(tools);
    let messages = requests[0]["messages"].as_array().expect("messages");
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"], "SYSTEM_PROMPT_SENTINEL");
    assert_eq!(messages[1]["role"], "user");
    let snapshot = messages[1]["content"].as_str().expect("snapshot");
    assert!(snapshot.starts_with("Lights:\n"));
    assert!(snapshot.contains("id=light-a name=\"Alpha Lamp\""));
    assert!(snapshot.contains("Groups:\n"));
    assert!(snapshot.contains("id=room-1 name=\"Living Room\""));
    assert!(!snapshot.contains("kind="));
    assert!(!snapshot.contains("members="));
    assert!(!snapshot.contains("on="));
    assert_eq!(messages[2]["role"], "user");
    assert_eq!(messages[2]["content"], "Binary prompt");

    let output = run_binary(&base_args, Some("repl prompt\n/exit\n"), &envs);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr_text(&output));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("Binary reply"), "{stdout}");
    assert_eq!(stdout.matches("Binary reply").count(), 1, "{stdout}");
    assert!(stdout.contains("[I]> "), "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=1 assistant_steps=1 tool_calls=0"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr_text(&output).is_empty());
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let messages = requests[1]["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[1]["content"], snapshot);
    assert_eq!(messages[2]["content"], "repl prompt");
    assert_no_secret("stdout", &stdout_text(&output), MODEL_TOKEN);
    assert_no_secret("stderr", &stderr_text(&output), MODEL_TOKEN);
    let log_contents = std::fs::read_to_string(&log_path).expect("state log");
    let records = parse_state_log(&log_path);
    let actions = assert_state_log_records(&records);
    assert_eq!(
        actions
            .iter()
            .filter(|action| *action == "session_started")
            .count(),
        2
    );
    assert_eq!(
        actions
            .iter()
            .filter(|action| *action == "seed_started")
            .count(),
        2
    );
    let seed_records: Vec<&Value> = records
        .iter()
        .filter(|record| record["action"] == "seed_started")
        .collect();
    assert_eq!(seed_records.len(), 2);
    for seed in seed_records {
        assert_eq!(seed["sequence"], json!(2));
        assert_eq!(
            seed["delta"]["state"]["seed_status"],
            json!({"before": {"state": "idle"}, "after": {"state": "loading"}})
        );
        assert_eq!(
            seed["delta"]["state"]["seed_generation"],
            json!({"before": 0, "after": 1})
        );
    }
    let seeded = records
        .iter()
        .find(|record| record["action"] == "seed_succeeded")
        .expect("seed_succeeded record");
    let light = &seeded["delta"]["resources"]["light/light-a"];
    assert!(light.get("before").is_none());
    assert!(light.get("after").is_some());
    assert_no_secret("state log", &log_contents, MODEL_TOKEN);
    assert_no_secret("state log", &log_contents, APP_KEY);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TerminalFlags {
    iflag: u32,
    oflag: u32,
    cflag: u32,
    lflag: u32,
    vmin: u8,
    vtime: u8,
}

fn terminal_flags(fd: i32) -> TerminalFlags {
    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    assert_eq!(
        unsafe { libc::tcgetattr(fd, &mut termios) },
        0,
        "tcgetattr failed"
    );
    TerminalFlags {
        iflag: termios.c_iflag,
        oflag: termios.c_oflag,
        cflag: termios.c_cflag,
        lflag: termios.c_lflag,
        vmin: termios.c_cc[libc::VMIN as usize],
        vtime: termios.c_cc[libc::VTIME as usize],
    }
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
        Some((
            File::from_raw_fd(master_fd),
            File::from_raw_fd(slave_fd),
        ))
    }
}

fn after_last<'a>(text: &'a str, marker: &str) -> &'a str {
    text.rsplit_once(marker)
        .map(|(_, tail)| tail)
        .unwrap_or(text)
}

struct PtySession {
    master: File,
    control_slave: File,
    child: Child,
    output: Vec<u8>,
    before: TerminalFlags,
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
            self
                .output
                .extend_from_slice(&buffer[..read as usize]);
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
        terminal_flags(self.control_slave.as_raw_fd()) == self.before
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

#[test]
fn pty_default_binary_editor_modes_multiline_search_history_clear_exit() {
    let temp = TempDir::new("pty-editor");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let model = MockOpenAi::start();
    let bridge = MockBridge::start();
    let config = write_binary_colored_config(&temp, &model.base_url);
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let mut envs = binary_env(&fingerprint, &log_text, &data_text, None);
    envs.push(("TERM", "xterm-256color"));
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

    let initial = pty.read_until(Duration::from_secs(10), "initial prompt", |text| {
        text.contains("[I]> ")
    });
    assert!(initial.contains("\x1b[38;5;16m[I]> \x1b[0m"), "{initial:?}");

    pty.write_all(b"alpha beta");
    pty.read_until(Duration::from_secs(10), "typed text", |text| {
        text.contains("alpha beta")
    });
    pty.write_all(b"\x1b");
    pty.read_until(Duration::from_secs(10), "normal mode", |text| {
        text.contains("[N]> ")
    });
    pty.write_all(b"/beta\r");
    pty.read_until(Duration::from_secs(10), "search match", |text| {
        text.contains("alpha beta\r\x1b[11C")
    });
    pty.write_all(b"\x03");
    let cancelled = pty.read_until(Duration::from_secs(10), "ctrl-c notice", |text| {
        text.contains("input cancelled")
    });
    assert!(
        cancelled.contains("press Ctrl+C again to exit"),
        "{cancelled:?}"
    );
    pty.read_until(Duration::from_secs(10), "prompt after ctrl-c", |text| {
        after_last(text, "input cancelled").contains("[I]> ")
    });

    pty.write_all(b"line one\nline two\r");
    pty.read_until(Duration::from_secs(10), "first response", |text| {
        text.contains("Binary reply")
    });
    pty.read_until(Duration::from_secs(10), "prompt after response", |text| {
        after_last(text, "Binary reply").contains("[I]> ")
    });
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    let messages = requests[0]["messages"].as_array().expect("messages");
    let last = messages.last().expect("last message");
    assert_eq!(last["role"], "user");
    assert_eq!(last["content"], "line one\nline two");

    pty.write_all(b"\x1b[A");
    pty.read_until(Duration::from_secs(10), "history recall", |text| {
        let tail = after_last(text, "Binary reply");
        tail.contains("line one") && tail.contains("line two")
    });
    assert_eq!(model.requests().len(), 1);

    pty.write_all(b"\x03");
    pty.read_until(Duration::from_secs(10), "clear line notice", |text| {
        after_last(text, "Binary reply").contains("input cancelled")
    });
    pty.read_until(Duration::from_secs(10), "prompt after clear line", |text| {
        after_last(text, "input cancelled").contains("[I]> ")
    });

    pty.write_all(b"/clear\r");
    pty.read_until(Duration::from_secs(10), "clear screen", |text| {
        after_last(text, "input cancelled").contains("\x1b[2J")
    });
    pty.read_until(Duration::from_secs(10), "prompt after clear", |text| {
        after_last(text, "\x1b[2J").contains("[I]> ")
    });

    pty.write_all(b"/exit\r");
    let code = pty.wait_exit(Duration::from_secs(10));
    let output = pty.output();
    assert_eq!(code, 0, "{output}");
    assert!(output.contains("[stats] summary"), "{output}");
    assert!(
        output.contains("turns=1 assistant_steps=1 tool_calls=0"),
        "{output}"
    );
    assert!(output.contains("[I]> "), "{output}");
    assert!(output.contains("[N]> "), "{output}");
    assert!(pty.restored(), "terminal was not restored");
    assert_eq!(model.requests().len(), 1);
    let stream_deadline = Instant::now() + Duration::from_secs(5);
    while bridge.active_streams() != 0 {
        assert!(
            Instant::now() < stream_deadline,
            "SSE connection remained active after shutdown"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn pty_terminal_color_capability_failure_uses_shared_error() {
    let temp = TempDir::new("pty-color-failure");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let model = MockOpenAi::start();
    let bridge = MockBridge::start();
    let config = write_binary_colored_config(&temp, &model.base_url);
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let mut envs = binary_env(&fingerprint, &log_text, &data_text, None);
    envs.push(("TERM", "dumb"));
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
    let code = pty.wait_exit(Duration::from_secs(10));
    let output = pty.output();
    assert_eq!(code, 1, "{output}");
    assert!(output.contains("terminal does not support 256 colors"), "{output}");
    assert!(output.contains("TERM=\"dumb\""), "{output}");
    assert!(!output.contains("\x1b["), "{output}");
    assert!(pty.restored(), "terminal was not restored");
    assert_eq!(model.requests().len(), 0);
}

#[test]
fn pty_single_sigint_shows_graceful_notice_and_restores_terminal() {
    let temp = TempDir::new("pty-sigint-graceful");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let model = MockOpenAi::start();
    let bridge = MockBridge::start();
    let config = write_binary_config(&temp, &model.base_url);
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let mut envs = binary_env(&fingerprint, &log_text, &data_text, None);
    envs.push(("TERM", "xterm-256color"));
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
    pty.read_until(Duration::from_secs(10), "initial prompt", |text| {
        text.contains("[I]> ")
    });
    let pid = pty.child.id() as libc::pid_t;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGINT) }, 0);
    let code = pty.wait_exit(Duration::from_secs(10));
    let output = pty.output();
    assert_eq!(code, 0, "{output}");
    assert!(
        output.contains("shutting down gracefully (press Ctrl+C again to force exit)"),
        "{output}"
    );
    assert!(output.contains("[stats] summary"), "{output}");
    assert!(pty.restored(), "terminal was not restored");
    assert_eq!(model.requests().len(), 0);
}

#[test]
fn pty_forced_signal_exits_130_and_restores_terminal() {
    let temp = TempDir::new("pty-sigint-force");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let model = MockOpenAi::start_with(|_| {
        thread::sleep(Duration::from_millis(500));
        (
            200,
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Binary reply\"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .to_owned(),
        )
    });
    let bridge = MockBridge::start();
    let config = write_binary_config(&temp, &model.base_url);
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let data_dir = temp.path().join("xdg-data");
    let data_text = data_dir.to_string_lossy().into_owned();
    let mut envs = binary_env(&fingerprint, &log_text, &data_text, None);
    envs.push(("TERM", "xterm-256color"));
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
    pty.read_until(Duration::from_secs(10), "initial prompt", |text| {
        text.contains("[I]> ")
    });
    pty.write_all(b"slow prompt\r");
    let deadline = Instant::now() + Duration::from_secs(10);
    while model.requests().is_empty() {
        assert!(Instant::now() < deadline, "model request was not received");
        thread::sleep(Duration::from_millis(10));
    }
    let pid = pty.child.id() as libc::pid_t;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGINT) }, 0);
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let code = pty.wait_exit(Duration::from_secs(10));
    let output = pty.output();
    assert_eq!(code, 130, "{output}");
    assert!(!output.contains("[stats] summary"), "{output}");
    assert!(pty.restored(), "terminal was not restored");
    assert_eq!(model.requests().len(), 1);
}
