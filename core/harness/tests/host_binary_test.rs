use std::io::{self, Read, Write};
use std::net::{Shutdown as SocketShutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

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
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let address = listener.local_addr().expect("local addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_thread = Arc::clone(&requests);
        thread::spawn(move || {
            let body = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Binary reply\"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            let head = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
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
    stop: Arc<AtomicBool>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
}

impl MockBridge {
    fn start() -> Self {
        let state = Arc::new(BridgeState {
            resources: binary_resources(),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let (sender, receiver) = std::sync::mpsc::channel();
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
                            let state = Arc::clone(&state);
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
            stop,
            join: Mutex::new(Some(join)),
        }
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

fn binary_env<'a>(
    fingerprint: &'a str,
    log_path: &'a str,
    home: Option<&'a str>,
) -> Vec<(&'a str, &'a str)> {
    let mut envs = vec![
        ("HUE_BRIDGE_CERT_SHA256", fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        ("HUE_STATE_LOG", log_path),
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

#[test]
fn binary_one_shot_and_repl_use_loopback_services_and_inject_snapshot() {
    let temp = TempDir::new("binary-run");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let model = MockOpenAi::start();
    let bridge = MockBridge::start();
    let config = write_binary_config(&temp, &model.base_url);
    let log_path = temp.path().join("state.jsonl");
    let log_text = log_path.to_string_lossy().into_owned();
    let envs = binary_env(&fingerprint, &log_text, None);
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
    assert!(log_contents.contains("seed_started"));
    assert_no_secret("state log", &log_contents, MODEL_TOKEN);
    assert_no_secret("state log", &log_contents, APP_KEY);
}
