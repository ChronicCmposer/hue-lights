use std::collections::BTreeMap;
use std::future::Future;
use std::fs::OpenOptions;
use std::io::{self, Cursor, Read, Write};
use std::net::{Shutdown as SocketShutdown, TcpListener, TcpStream};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hue_harness_core::SchedulerInbox;
use hue_harness_host::{
    Command, HostStreams, METRICS_LOG_FILE, RunOptions, SCHEDULER_FILE, SharedWriter,
    STATE_LOG_ENV, build_snapshot, parse_args, resolve_metrics_log_path,
    resolve_scheduler_store_path, resolve_state_log_path, run_host,
};
use hue_scheduler::{
    AddJobOutcome, Baseline, JobOptions, JobStatus, NewJob, SchedulerClock, SchedulerStore,
    TargetKind as SchedulerTargetKind, TargetResult, TargetResultStatus, TargetSpec,
    TargetWriteSpec, TerminalResult, TerminalStatus, Trigger, WriteSpec, format_utc_ms,
    notification_id_for_job,
};
use libhue::{
    BridgeEndpoint, GroupedLightResource, HueError, LightResource, LightState, RoomResource,
    ZoneResource, build_group_views,
};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener as TokioTcpListener, TcpStream as TokioTcpStream};
use tokio_rustls::TlsAcceptor;

mod test_build_info {
    include!(env!("HOST_BUILD_INFO_RS"));
}

const SERVER_CERT_DER: &[u8] = include_bytes!("fixtures/tls/localhost-cert.der");
const SERVER_KEY_PKCS8_DER: &[u8] = include_bytes!("fixtures/tls/localhost-key.pkcs8.der");
const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";
const MODEL_TOKEN: &str = "cfg-secret-token-value";
const SYSTEM_PROMPT: &str = "SYSTEM_PROMPT_SENTINEL";

static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "hue-host-test-{label}-{}-{id}",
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

#[derive(Clone)]
struct SharedBuffer {
    bytes: Arc<Mutex<Vec<u8>>>,
}

impl SharedBuffer {
    fn new() -> Self {
        Self {
            bytes: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn text(&self) -> String {
        String::from_utf8(
            self.bytes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
        )
        .expect("utf-8 output")
    }
}

impl Write for SharedBuffer {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.bytes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn host_streams(input: &str) -> (HostStreams, SharedBuffer, SharedBuffer) {
    let stdout = SharedBuffer::new();
    let stderr = SharedBuffer::new();
    let streams = HostStreams::new(
        Box::new(Cursor::new(input.as_bytes().to_vec())),
        SharedWriter::new(Box::new(stdout.clone())),
        SharedWriter::new(Box::new(stderr.clone())),
    );
    (streams, stdout, stderr)
}

fn run_capture_ttys<D, Fut>(
    args: &[String],
    input: &str,
    env: &impl Fn(&str) -> Option<String>,
    discover: D,
    is_tty: bool,
) -> (u8, String, String)
where
    D: FnOnce() -> Fut,
    Fut: Future<Output = Result<BridgeEndpoint, HueError>>,
{
    let (mut streams, stdout, stderr) = host_streams(input);
    streams = streams.with_tty(is_tty);
    let code = run_host(args, env, discover, &mut streams);
    (code, stdout.text(), stderr.text())
}

fn run_capture<D, Fut>(
    args: &[String],
    input: &str,
    env: &impl Fn(&str) -> Option<String>,
    discover: D,
) -> (u8, String, String)
where
    D: FnOnce() -> Fut,
    Fut: Future<Output = Result<BridgeEndpoint, HueError>>,
{
    run_capture_ttys(args, input, env, discover, false)
}

fn env_lookup(entries: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
    let map: BTreeMap<String, String> = entries
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    move |name| map.get(name).cloned()
}

fn cert_fingerprint(der: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, der);
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct ConfigSpec<'a> {
    base_url: &'a str,
    api_token: &'a str,
    system_prompt: &'a str,
    context_window_tokens: usize,
    reserved_output_tokens: usize,
    safety_margin_tokens: usize,
    max_tool_output_bytes: usize,
    max_tool_rounds: usize,
}

fn write_config(dir: &TempDir, name: &str, spec: &ConfigSpec<'_>) -> PathBuf {
    let path = dir.path().join(name);
    let document = json!({
        "apiToken": spec.api_token,
        "baseUrl": format!("{}/v1", spec.base_url),
        "model": "deepseek-v4.1-flash",
        "systemPrompt": spec.system_prompt,
        "contextWindowTokens": spec.context_window_tokens,
        "reservedOutputTokens": spec.reserved_output_tokens,
        "safetyMarginTokens": spec.safety_margin_tokens,
        "maxToolOutputBytes": spec.max_tool_output_bytes,
        "maxToolRounds": spec.max_tool_rounds
    });
    std::fs::write(&path, document.to_string()).expect("write config");
    path
}

fn write_colored_config(dir: &TempDir, name: &str, spec: &ConfigSpec<'_>) -> PathBuf {
    let path = write_config(dir, name, spec);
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

fn patch_config(path: &Path, key: &str, value: Value) {
    let mut document: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("read config"))
            .expect("config JSON");
    document[key] = value;
    std::fs::write(path, document.to_string()).expect("write config");
}

fn default_spec<'a>(base_url: &'a str) -> ConfigSpec<'a> {
    ConfigSpec {
        base_url,
        api_token: MODEL_TOKEN,
        system_prompt: SYSTEM_PROMPT,
        context_window_tokens: 100_000,
        reserved_output_tokens: 1_000,
        safety_margin_tokens: 64,
        max_tool_output_bytes: 16_384,
        max_tool_rounds: 4,
    }
}

fn host_env(log_path: &Path) -> impl Fn(&str) -> Option<String> + use<> {
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let log_text = log_path.to_string_lossy().into_owned();
    let data_text = log_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("xdg-data")
        .to_string_lossy()
        .into_owned();
    let entries = vec![
        ("HUE_BRIDGE_CERT_SHA256", fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY.to_owned()),
        (STATE_LOG_ENV, log_text),
        ("XDG_DATA_HOME", data_text),
    ];
    let map: BTreeMap<String, String> = entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    move |name| map.get(name).cloned()
}

fn host_args(config: &Path, server: &TestBridge, prompt: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        server.endpoint.to_string(),
    ];
    if let Some(prompt) = prompt {
        args.push(prompt.to_owned());
    }
    args
}

fn scheduler_store_path_for(data_root: &Path) -> PathBuf {
    data_root.join("hue-lights").join(SCHEDULER_FILE)
}

fn admit_scheduler_notification(
    store: &SchedulerStore,
    created_at_ms: u64,
    completed_at_ms: u64,
    request_id: &str,
    text: &str,
    extra_metadata: Value,
) -> (String, String) {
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
    let notification_id = notification_id_for_job(&job_id);
    let terminal = TerminalResult::new(TerminalStatus::Fired, completed_at_ms)
        .with_summary("completed in host test")
        .with_diagnostics(vec!["host test completed".to_owned()])
        .with_targets(vec![
            TargetResult::new("light-a", TargetResultStatus::AppliedVerified)
                .with_verified(true, Vec::new())
                .with_diagnostics(vec!["ok".to_owned()]),
        ])
        .with_attempts(1);
    let mut metadata = Map::new();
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
    metadata.insert("summary".to_owned(), json!("completed in host test"));
    if let Some(extra) = extra_metadata.as_object() {
        for (key, value) in extra {
            metadata.insert(key.clone(), value.clone());
        }
    }
    let job_id_for_update = job_id.clone();
    let metadata_for_update = metadata.clone();
    store
        .update(|data| {
            data.mark_terminal(&job_id_for_update, terminal.clone())?;
            data.admit_notification(
                &job_id_for_update,
                TerminalStatus::Fired,
                completed_at_ms,
                text.to_owned(),
                metadata_for_update.clone(),
            )?;
            Ok(())
        })
        .expect("seed scheduler notification");
    (job_id, notification_id)
}

fn seed_scheduler_notification(
    data_root: &Path,
    created_at_ms: u64,
    completed_at_ms: u64,
    request_id: &str,
    text: &str,
    extra_metadata: Value,
) -> (String, String) {
    let scheduler_path = scheduler_store_path_for(data_root);
    std::fs::create_dir_all(scheduler_path.parent().expect("scheduler parent"))
        .expect("scheduler dir");
    let store = SchedulerStore::new(scheduler_path);
    admit_scheduler_notification(
        &store,
        created_at_ms,
        completed_at_ms,
        request_id,
        text,
        extra_metadata,
    )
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

fn parse_state_log(contents: &str) -> Vec<Value> {
    contents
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

fn light_resource_json(
    id: &str,
    name: &str,
    on: bool,
    brightness: Option<f64>,
    color_xy: Option<(f64, f64)>,
    mirek: Option<u16>,
) -> Value {
    let mut value = json!({
        "id": id,
        "type": "light",
        "id_v1": format!("/lights/{id}"),
        "owner": {"rid": "device-1", "rtype": "device"},
        "metadata": {"name": name, "archetype": "desk_lamp"},
        "on": {"on": on}
    });
    if let Some(brightness) = brightness {
        value["dimming"] = json!({"brightness": brightness, "min_dim_level": 1.0});
    }
    if let Some((x, y)) = color_xy {
        value["color"] = json!({"xy": {"x": x, "y": y}, "gamut_type": "C"});
    }
    if let Some(mirek) = mirek {
        value["color_temperature"] = json!({
            "mirek": mirek,
            "mirek_valid": true,
            "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 500}
        });
    }
    value
}

fn group_resource_json(kind: &str, id: &str, name: &str, light_ids: &[&str]) -> Value {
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
    brightness: Option<f64>,
    color_xy: Option<(f64, f64)>,
) -> Value {
    let mut value = json!({
        "id": id,
        "type": "grouped_light",
        "id_v1": format!("/groups/{id}"),
        "owner": {"rid": owner_rid, "rtype": owner_rtype},
        "on": {"on": on}
    });
    if let Some(brightness) = brightness {
        value["dimming"] = json!({"brightness": brightness});
    }
    if let Some((x, y)) = color_xy {
        value["color"] = json!({"xy": {"x": x, "y": y}});
    }
    value
}

fn scene_json(id: &str, name: &str) -> Value {
    json!({
        "id": id,
        "type": "scene",
        "id_v1": format!("/scenes/{id}"),
        "actions": [],
        "group": {"rid": "room-living", "rtype": "room"},
        "metadata": {"name": name},
        "status": {"active": "inactive"},
        "speed": 1.0,
        "auto_dynamic": false
    })
}

fn snapshot_resources() -> Vec<Value> {
    let mut light_b = light_resource_json(
        "light-b",
        "Zed Desk",
        true,
        Some(50.0),
        Some((0.3, 0.4)),
        Some(250),
    );
    light_b["effects"] = json!({"effect": "prism"});
    light_b["alert"] = json!({"action": "breathe"});
    light_b["gradient"] = json!({"points": [{"color": {"xy": {"x": 0.1, "y": 0.2}}}]});
    vec![
        bridge_json(),
        light_b,
        light_resource_json("light-a", "Alpha Lamp", false, Some(20.0), None, Some(300)),
        light_resource_json("light-c", "Alpha Lamp", true, None, None, None),
        group_resource_json("room", "room-living", "Living Room", &["light-b", "light-a"]),
        group_resource_json("zone", "zone-hall", "Hall", &["light-a"]),
        grouped_light_json(
            "grouped-room",
            "room-living",
            "room",
            true,
            Some(75.0),
            Some((0.5, 0.6)),
        ),
        scene_json("scene-1", "Scene Should Be Omitted"),
    ]
}

const EXPECTED_SNAPSHOT: &str = "Lights:\n- id=light-a name=\"Alpha Lamp\"\n- id=light-c name=\"Alpha Lamp\"\n- id=light-b name=\"Zed Desk\"\nGroups:\n- id=zone-hall name=\"Hall\"\n- id=room-living name=\"Living Room\"";

fn snapshot_from_resources(resources: &[Value]) -> String {
    let lights: Vec<LightResource> = resources
        .iter()
        .filter(|resource| resource.get("type").and_then(Value::as_str) == Some("light"))
        .map(|resource| serde_json::from_value(resource.clone()).expect("light model"))
        .collect();
    let rooms: Vec<RoomResource> = resources
        .iter()
        .filter(|resource| resource.get("type").and_then(Value::as_str) == Some("room"))
        .map(|resource| serde_json::from_value(resource.clone()).expect("room model"))
        .collect();
    let zones: Vec<ZoneResource> = resources
        .iter()
        .filter(|resource| resource.get("type").and_then(Value::as_str) == Some("zone"))
        .map(|resource| serde_json::from_value(resource.clone()).expect("zone model"))
        .collect();
    let grouped_lights: Vec<GroupedLightResource> = resources
        .iter()
        .filter(|resource| resource.get("type").and_then(Value::as_str) == Some("grouped_light"))
        .map(|resource| serde_json::from_value(resource.clone()).expect("grouped light model"))
        .collect();
    let groups = build_group_views(&rooms, &zones, &grouped_lights, &lights);
    build_snapshot(&lights, &groups)
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    target: String,
}

#[derive(Clone)]
enum StreamMessage {
    Data(String),
    Close,
}

struct BridgeState {
    resources: Mutex<Vec<Value>>,
    requests: Mutex<Vec<RecordedRequest>>,
    fail_seeds: AtomicUsize,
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
            fail_seeds: AtomicUsize::new(0),
            stream_connects: AtomicUsize::new(0),
            active_streams: AtomicUsize::new(0),
            events,
        }
    }

    fn fail_next_seeds(&self, count: usize) {
        self.fail_seeds.store(count, Ordering::SeqCst);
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

    fn emit_update(&self, event_id: &str, resources: Vec<Value>) {
        let payload = serde_json::to_string(&json!([{
            "id": event_id,
            "creationtime": "2026-12-27T00:00:00Z",
            "type": "update",
            "data": resources
        }]))
        .expect("payload");
        let _ = self.events.send(StreamMessage::Data(format!(
            "id: {event_id}\ndata: {payload}\n\n"
        )));
    }

    fn active_streams(&self) -> usize {
        self.active_streams.load(Ordering::SeqCst)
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
        401 => "Unauthorized",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

async fn serve_connection(
    socket: TokioTcpStream,
    acceptor: TlsAcceptor,
    state: Arc<BridgeState>,
) -> io::Result<()> {
    let tls = acceptor.accept(socket).await?;
    let mut buffer = Vec::new();
    let mut scratch = [0_u8; 1024];
    let mut tls = tls;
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
    state
        .requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(RecordedRequest {
            method: method.clone(),
            target: target.clone(),
        });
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
    if method == "GET" && target == "/eventstream/clip/v2" {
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
    let (status, response_body) = match (method.as_str(), target.as_str()) {
        ("GET", "/clip/v2/resource") => {
            if state
                .fail_seeds
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                (500, "{\"errors\":[],\"data\":[]}".to_owned())
            } else {
                let resources = state
                    .resources
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                (200, BridgeState::envelope(resources))
            }
        }
        ("GET", path)
            if path.starts_with("/clip/v2/resource/light/")
                || path.starts_with("/clip/v2/resource/scene/")
                || path.starts_with("/clip/v2/resource/room/")
                || path.starts_with("/clip/v2/resource/zone/")
                || path.starts_with("/clip/v2/resource/grouped_light/") =>
        {
            let mut segments = path.rsplit('/');
            let id = segments.next().unwrap_or_default();
            let kind = segments.next().unwrap_or_default();
            match state.resource_by_type_and_id(kind, id) {
                Some(resource) => (200, BridgeState::envelope(vec![resource])),
                None => (404, BridgeState::envelope(vec![])),
            }
        }
        _ => (404, BridgeState::envelope(vec![])),
    };
    let response = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        reason(status),
        response_body.len()
    );
    tls.write_all(response.as_bytes()).await?;
    tls.write_all(response_body.as_bytes()).await?;
    tls.flush().await?;
    let _ = tls.shutdown().await;
    Ok(())
}

#[derive(Clone, Debug)]
struct CapturedRequest {
    head: String,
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

struct ResponseSpec {
    status: &'static str,
    content_type: Option<&'static str>,
    body: Vec<u8>,
    chunk_size: usize,
    gate: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ResponseSpec {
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
            chunk_size: 19,
            gate: None,
        }
    }

    fn sse_gated(events: Vec<Value>, gate: Arc<dyn Fn() + Send + Sync>) -> Self {
        let first_event_size = format!("data: {}\n\n", events[0]).len().max(1);
        let mut spec = Self::sse(events);
        spec.chunk_size = first_event_size;
        spec.gate = Some(gate);
        spec
    }

    fn status(status: &'static str, body: Value) -> Self {
        Self {
            status,
            content_type: Some("application/json"),
            body: body.to_string().into_bytes(),
            chunk_size: 19,
            gate: None,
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
        for (index, chunk) in self.body.chunks(self.chunk_size.max(1)).enumerate() {
            if stream.write_all(chunk).is_err() {
                return;
            }
            let _ = stream.flush();
            if index == 0 {
                if let Some(gate) = &self.gate {
                    gate();
                }
            }
        }
    }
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
            return CapturedRequest { head, body };
        }
        match stream.read(&mut temp) {
            Ok(0) | Err(_) => {
                return CapturedRequest {
                    head: String::from_utf8_lossy(&buffer).to_string(),
                    body: Vec::new(),
                };
            }
            Ok(read) => buffer.extend_from_slice(&temp[..read]),
        }
    }
}

struct MockOpenAi {
    base_url: String,
    captured: Arc<Mutex<Vec<CapturedRequest>>>,
}

impl MockOpenAi {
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

    fn requests(&self) -> Vec<CapturedRequest> {
        self.captured
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn request_count(&self) -> usize {
        self.captured
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

fn text_events(content: &str, finish_reason: &str) -> Vec<Value> {
    vec![
        json!({"choices": [{"index": 0, "delta": {"content": content}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": finish_reason}]}),
    ]
}

fn usage_event(prompt_tokens: u64, completion_tokens: u64) -> Value {
    json!({
        "choices": [],
        "usage": {
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": prompt_tokens + completion_tokens
        }
    })
}

fn tool_call_events(calls: &[(&str, &str, &str)]) -> Vec<Value> {
    let deltas: Vec<Value> = calls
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
        .collect();
    vec![
        json!({"choices": [{"index": 0, "delta": {"tool_calls": deltas}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}),
    ]
}

fn no_discovery() -> impl Future<Output = Result<BridgeEndpoint, HueError>> {
    async { Err(HueError::discovery("discovery must not run")) }
}

#[test]
fn snapshot_content_order_membership_and_omission_are_deterministic() {
    let snapshot = snapshot_from_resources(&snapshot_resources());
    assert_eq!(snapshot, EXPECTED_SNAPSHOT);
    assert!(!snapshot.contains("Scene Should Be Omitted"));
    assert!(!snapshot.contains("prism"));
    assert!(!snapshot.contains("breathe"));
    assert!(!snapshot.contains("gradient"));
    assert!(snapshot.starts_with("Lights:\n"));
    assert!(snapshot.contains("\nGroups:\n"));
}

#[test]
fn snapshot_escapes_names_and_never_truncates() {
    let escaped = serde_json::from_value::<LightResource>(light_resource_json(
        "light-1",
        "Lamp \"Main\"\nLine",
        true,
        None,
        None,
        None,
    ))
    .expect("light");
    let snapshot = build_snapshot(&[escaped], &[]);
    assert_eq!(
        snapshot,
        "Lights:\n- id=light-1 name=\"Lamp \\\"Main\\\"\\nLine\"\nGroups:"
    );
    assert_eq!(snapshot.lines().count(), 3);

    let lights: Vec<LightResource> = (0..200)
        .map(|index| {
            let id = format!("light-{index:03}");
            let name = format!("Light {index:03}");
            serde_json::from_value(light_resource_json(
                &id,
                &name,
                index % 2 == 0,
                Some(50.0),
                None,
                None,
            ))
            .expect("light")
        })
        .collect();
    let large = build_snapshot(&lights, &[]);
    let lines: Vec<&str> = large.lines().collect();
    assert_eq!(lines.len(), 202);
    assert!(lines[1].contains("Light 000"));
    assert!(lines[200].contains("Light 199"));
    assert_eq!(lines[201], "Groups:");
}

#[test]
fn snapshot_handles_empty_sections() {
    assert_eq!(build_snapshot(&[], &[]), "Lights:\nGroups:");
}

#[test]
fn state_log_path_resolution_prefers_override_then_xdg_then_home() {
    let none = env_lookup(&[]);
    assert!(resolve_state_log_path(&none).is_err());

    let override_path = env_lookup(&[
        (STATE_LOG_ENV, "/var/log/custom.jsonl"),
        ("XDG_STATE_HOME", "/xdg/state"),
        ("HOME", "/home/user"),
    ]);
    assert_eq!(
        resolve_state_log_path(&override_path).expect("override"),
        PathBuf::from("/var/log/custom.jsonl")
    );

    let xdg = env_lookup(&[
        (STATE_LOG_ENV, ""),
        ("XDG_STATE_HOME", "/xdg/state"),
        ("HOME", "/home/user"),
    ]);
    assert_eq!(
        resolve_state_log_path(&xdg).expect("xdg"),
        PathBuf::from("/xdg/state/hue-lights/state-updates.jsonl")
    );

    let home = env_lookup(&[("XDG_STATE_HOME", ""), ("HOME", "/home/user")]);
    assert_eq!(
        resolve_state_log_path(&home).expect("home"),
        PathBuf::from("/home/user/.local/state/hue-lights/state-updates.jsonl")
    );
}

#[test]
fn scheduler_store_path_resolution_prefers_xdg_data_then_home() {
    let none = env_lookup(&[]);
    assert!(resolve_scheduler_store_path(&none).is_err());

    let xdg = env_lookup(&[
        ("XDG_DATA_HOME", "/xdg/data"),
        ("HOME", "/home/user"),
    ]);
    assert_eq!(
        resolve_scheduler_store_path(&xdg).expect("xdg"),
        PathBuf::from("/xdg/data")
            .join("hue-lights")
            .join(SCHEDULER_FILE)
    );

    let home = env_lookup(&[("XDG_DATA_HOME", ""), ("HOME", "/home/user")]);
    assert_eq!(
        resolve_scheduler_store_path(&home).expect("home"),
        PathBuf::from("/home/user")
            .join(".local")
            .join("share")
            .join("hue-lights")
            .join(SCHEDULER_FILE)
    );
}

#[test]
fn metrics_log_path_is_beside_resolved_state_log() {
    assert_eq!(
        resolve_metrics_log_path(Path::new("/var/log/custom.jsonl")),
        PathBuf::from("/var/log/tool-metrics.jsonl")
    );
    assert_eq!(
        resolve_metrics_log_path(Path::new("/xdg/state/hue-lights/state-updates.jsonl")),
        PathBuf::from("/xdg/state/hue-lights/tool-metrics.jsonl")
    );
    assert_eq!(
        resolve_metrics_log_path(Path::new("state.jsonl")),
        PathBuf::from("tool-metrics.jsonl")
    );
    assert_eq!(
        resolve_metrics_log_path(Path::new("/state.jsonl")),
        PathBuf::from("/tool-metrics.jsonl")
    );
}

#[test]
fn args_parse_help_version_options_and_errors() {
    assert_eq!(
        parse_args(&[]).expect("empty"),
        Command::Run(RunOptions {
            config_path: None,
            bridge: None,
            prompt: None,
        })
    );
    assert_eq!(parse_args(&["--help".to_owned()]).expect("help"), Command::Help);
    assert_eq!(
        parse_args(&["--version".to_owned()]).expect("version"),
        Command::Version
    );
    assert_eq!(
        parse_args(&[
            "--config".to_owned(),
            "/tmp/config.json".to_owned(),
            "--bridge".to_owned(),
            "127.0.0.1:8443".to_owned(),
            "hello".to_owned(),
        ])
        .expect("run"),
        Command::Run(RunOptions {
            config_path: Some("/tmp/config.json".to_owned()),
            bridge: Some("127.0.0.1:8443".to_owned()),
            prompt: Some("hello".to_owned()),
        })
    );
    let errors = vec![
        vec!["--unknown".to_owned()],
        vec!["--config".to_owned()],
        vec!["--config".to_owned(), "--bridge".to_owned(), "x".to_owned()],
        vec!["--bridge".to_owned()],
        vec!["--bridge".to_owned(), "--config".to_owned(), "x".to_owned()],
        vec!["one".to_owned(), "two".to_owned()],
        vec!["--config".to_owned(), "a".to_owned(), "--config".to_owned(), "b".to_owned()],
        vec!["--bridge".to_owned(), "a".to_owned(), "--bridge".to_owned(), "b".to_owned()],
        vec![String::new()],
    ];
    for case in errors {
        assert!(parse_args(&case).is_err(), "expected error for {case:?}");
    }
}

#[test]
fn help_and_version_work_before_config_or_secrets() {
    let env = env_lookup(&[]);
    let (code, stdout, stderr) = run_capture(&["--help".to_owned()], "", &env, no_discovery);
    assert_eq!(code, 0);
    assert!(stdout.contains("usage: hue-harness"));
    assert!(stdout.contains("--config <path>"));
    assert!(stdout.contains("--bridge <host[:port]>"));
    assert!(stderr.is_empty());

    let (code, stdout, stderr) = run_capture(&["--version".to_owned()], "", &env, no_discovery);
    assert_eq!(code, 0);
    assert_eq!(
        stdout,
        format!(
            "hue-harness {} ({})\n",
            test_build_info::VERSION,
            test_build_info::COMMIT
        )
    );
    assert!(stderr.is_empty());

    let (code, stdout, stderr) = run_capture(
        &["--config".to_owned()],
        "",
        &env,
        no_discovery,
    );
    assert_eq!(code, 2);
    assert!(stdout.is_empty());
    assert!(stderr.contains("--config requires a path"));
    assert!(stderr.contains("usage: hue-harness"));

    let (code, stdout, stderr) = run_capture(
        &["--unknown".to_owned()],
        "",
        &env,
        no_discovery,
    );
    assert_eq!(code, 2);
    assert!(stdout.is_empty());
    assert!(stderr.contains("unknown argument: --unknown"));
}

#[test]
fn config_load_failures_are_clear_and_secret_free() {
    let temp = TempDir::new("config-errors");
    let secret = "config-file-secret-token";
    let invalid = temp.path().join("invalid.json");
    std::fs::write(
        &invalid,
        json!({"baseUrl": "not-a-url", "apiToken": secret}).to_string(),
    )
    .expect("write invalid config");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let env = env_lookup(&[]);
    let args = vec![
        "--config".to_owned(),
        invalid.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
        "hello".to_owned(),
    ];
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("startup failed"));
    assert!(stderr.contains("invalid config"));
    assert_no_secret("stderr", &stderr, secret);
    assert_eq!(model.request_count(), 0);
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 0);

    let missing = temp.path().join("missing.json");
    let args = vec![
        "--config".to_owned(),
        missing.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
    ];
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("config file"));
    assert!(stderr.contains("does not exist"));
    assert!(!missing.exists());
    assert_eq!(model.request_count(), 0);
}

impl MockOpenAi {
    fn base_url(&self) -> &str {
        &self.base_url
    }
}

#[test]
fn missing_hue_secrets_fail_startup_before_seed_and_model() {
    let temp = TempDir::new("missing-secrets");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let log_path = temp.path().join("state.jsonl");
    let args = host_args(&config, &bridge, Some("hello"));

    let missing_fingerprint = env_lookup(&[(STATE_LOG_ENV, log_path.to_str().expect("path"))]);
    let (code, stdout, stderr) =
        run_capture(&args, "", &missing_fingerprint, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("HUE_BRIDGE_CERT_SHA256"));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 0);
    assert_eq!(model.request_count(), 0);

    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let missing_key = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
    ]);
    let (code, stdout, stderr) = run_capture(&args, "", &missing_key, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("HUE_APPLICATION_KEY"));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 0);
    assert_eq!(model.request_count(), 0);
}

#[test]
fn bridge_override_env_and_discovery_resolution_and_fail_fast() {
    let temp = TempDir::new("bridge-resolution");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let log_path = temp.path().join("state.jsonl");
    let data_root = temp.path().join("xdg-data");
    let data_text = data_root.to_string_lossy().into_owned();
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);

    let explicit_env = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        ("HUE_BRIDGE_HOST", "127.0.0.1:1"),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
        ("XDG_DATA_HOME", &data_text),
    ]);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) = run_capture(&args, "", &explicit_env, no_discovery);
    assert_eq!(code, 0, "explicit override failed: {stderr}");
    assert!(stdout.contains("[I]> "), "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=0"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 1);

    let env_host = bridge.endpoint.to_string();
    let env_bridge = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        ("HUE_BRIDGE_HOST", &env_host),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
        ("XDG_DATA_HOME", &data_text),
    ]);
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
    ];
    let (code, _stdout, stderr) = run_capture(&args, "", &env_bridge, no_discovery);
    assert_eq!(code, 0, "environment bridge failed: {stderr}");
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 2);

    let discovery_env = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
        ("XDG_DATA_HOME", &data_text),
    ]);
    let discovery_called = Arc::new(AtomicBool::new(false));
    let called_for_closure = discovery_called.clone();
    let discovered_endpoint = bridge.endpoint.clone();
    let (code, _stdout, stderr) = run_capture(
        &args,
        "",
        &discovery_env,
        move || {
            called_for_closure.store(true, Ordering::SeqCst);
            let endpoint = discovered_endpoint.clone();
            async move { Ok(endpoint) }
        },
    );
    assert_eq!(code, 0, "discovery bridge failed: {stderr}");
    assert!(discovery_called.load(Ordering::SeqCst));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 3);

    let (code, stdout, stderr) = run_capture(
        &args,
        "",
        &discovery_env,
        || async { Err(HueError::discovery("no bridge answered")) },
    );
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("no bridge answered"));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 3);

    let malformed_args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        "bad/host".to_owned(),
    ];
    let (code, stdout, stderr) = run_capture(&malformed_args, "", &discovery_env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("bridge endpoint"));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 3);
}

#[test]
fn unwritable_state_log_fails_startup_before_seed() {
    let temp = TempDir::new("unwritable-log");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let blocker = temp.path().join("blocker");
    std::fs::write(&blocker, "not a directory").expect("write blocker");
    let log_path = blocker.join("state.jsonl");
    let env = env_lookup(&[
        (
            "HUE_BRIDGE_CERT_SHA256",
            &cert_fingerprint(SERVER_CERT_DER),
        ),
        ("HUE_APPLICATION_KEY", APP_KEY),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
    ]);
    let args = host_args(&config, &bridge, Some("hello"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("state update log"));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 0);
    assert_eq!(model.request_count(), 0);
}

#[test]
fn missing_scheduler_data_directory_fails_startup_before_seed() {
    let temp = TempDir::new("missing-scheduler-data");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let log_path = temp.path().join("state.jsonl");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let env = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
    ]);
    let args = host_args(&config, &bridge, Some("hello"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("startup failed"), "{stderr}");
    assert!(stderr.contains("scheduler store path"), "{stderr}");
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 0);
    assert_eq!(model.request_count(), 0);
}

#[test]
fn scheduler_owner_lock_busy_fails_startup_before_seed() {
    let temp = TempDir::new("scheduler-owner-busy");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let log_path = temp.path().join("state.jsonl");
    let data_root = temp.path().join("xdg-data");
    let data_text = data_root.to_string_lossy().into_owned();
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let env = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
        ("XDG_DATA_HOME", &data_text),
    ]);
    let scheduler_path = data_root.join("hue-lights").join(SCHEDULER_FILE);
    let store = SchedulerStore::new(scheduler_path);
    let _owner = store.acquire_owner_lock().expect("owner lock");
    let args = host_args(&config, &bridge, Some("hello"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("startup failed"), "{stderr}");
    assert!(stderr.contains("owner lock"), "{stderr}");
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 0);
    assert_eq!(model.request_count(), 0);
}

#[test]
fn scheduler_startup_failure_releases_owner_lock() {
    let temp = TempDir::new("scheduler-startup-failure");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let log_path = temp.path().join("state.jsonl");
    let data_root = temp.path().join("xdg-data");
    let data_text = data_root.to_string_lossy().into_owned();
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let env = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
        ("XDG_DATA_HOME", &data_text),
    ]);
    let scheduler_path = data_root.join("hue-lights").join(SCHEDULER_FILE);
    std::fs::create_dir_all(scheduler_path.parent().expect("scheduler parent"))
        .expect("scheduler dir");
    std::fs::write(&scheduler_path, "{not json").expect("write corrupt scheduler store");
    let args = host_args(&config, &bridge, Some("hello"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("startup failed"), "{stderr}");
    assert!(stderr.contains("scheduler recovery failed"), "{stderr}");
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);
    assert_eq!(model.request_count(), 0);

    std::fs::remove_file(&scheduler_path).expect("remove corrupt scheduler store");
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("unused"), "{stdout}");
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);
    assert_eq!(model.request_count(), 1);
}

#[test]
fn startup_logs_session_started_before_seed_in_one_shot_and_repl_modes() {
    let temp = TempDir::new("session-start-order");
    let bridge = TestBridge::start(snapshot_resources());
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("Hello.", "stop")));
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    for (label, prompt, input) in [
        ("one-shot", Some("hello"), ""),
        ("repl", None, "/exit\n"),
    ] {
        let log_path = temp.path().join(format!("{label}.jsonl"));
        let env = host_env(&log_path);
        let args = host_args(&config, &bridge, prompt);
        let (code, _stdout, stderr) = run_capture(&args, input, &env, no_discovery);
        assert_eq!(code, 0, "{label} failed: {stderr}");
        let contents = std::fs::read_to_string(&log_path).expect("state log");
        let records = parse_state_log(&contents);
        let actions = assert_state_log_records(&records);
        assert_eq!(actions[0], "session_started", "{label}: {actions:?}");
        assert_eq!(actions[1], "seed_started", "{label}: {actions:?}");
        assert_eq!(
            records[1]["delta"]["state"]["seed_status"],
            json!({"before": {"state": "idle"}, "after": {"state": "loading"}})
        );
    }
}

#[test]
fn state_log_session_started_write_failure_fails_startup_before_seed() {
    let temp = TempDir::new("state-log-write-failure");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let log_path = temp.path().join("state.jsonl");
    std::os::unix::fs::symlink("/dev/full", &log_path).expect("symlink to full device");
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("hello"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("startup failed"), "{stderr}");
    assert!(stderr.contains("state update log failed"), "{stderr}");
    assert!(stderr.contains("failed to write"), "{stderr}");
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);
    assert_eq!(model.request_count(), 0);
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 0);
}

#[test]
fn state_log_records_each_dispatch_during_startup_and_listener_activity() {
    let temp = TempDir::new("state-log");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("logs").join("state-updates.jsonl");
    let bridge_state = bridge.state.clone();
    let handler_log = log_path.clone();
    let model = MockOpenAi::start(move |index, _| match index {
        0 => {
            wait_for_log_contains(
                &handler_log,
                "\"listener_connected\"",
                Duration::from_secs(4),
            );
            bridge_state.emit_update(
                "evt-update-1",
                vec![light_resource_json(
                    "light-a",
                    "Alpha Lamp",
                    true,
                    Some(30.0),
                    None,
                    Some(300),
                )],
            );
            wait_for_log_contains(&handler_log, "\"event_received\"", Duration::from_secs(4));
            ResponseSpec::sse(text_events("Logged.", "stop"))
        }
        _ => ResponseSpec::sse(text_events("Unexpected.", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("snapshot"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("Logged."), "{stdout}");
    assert_eq!(stdout.matches("Logged.").count(), 1, "{stdout}");
    assert!(stdout.contains("[stats] assistant step=1"), "{stdout}");
    assert!(!stdout.contains("[stats] summary"), "{stdout}");
    assert!(!stdout.contains("[I]> "), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");

    wait_until("listener stream closed", Duration::from_secs(3), || {
        bridge.state.active_streams() == 0
    });
    assert!(bridge.state.stream_connects() >= 1);

    let contents = std::fs::read_to_string(&log_path).expect("state log");
    let records = parse_state_log(&contents);
    let actions = assert_state_log_records(&records);
    assert_eq!(actions[0], "session_started");
    assert_eq!(actions[1], "seed_started");
    for expected in ["seed_started", "seed_succeeded", "listener_connected", "event_received"] {
        assert!(
            actions.iter().any(|action| action == expected),
            "missing {expected} in {actions:?}"
        );
    }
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
    let event = records
        .iter()
        .find(|record| record["action"] == "event_received")
        .expect("event_received record");
    let change = &event["delta"]["resources"]["light/light-a"];
    assert_eq!(change["before"]["on"]["on"], false);
    assert_eq!(change["after"]["on"]["on"], true);
    assert_eq!(change["after"]["dimming"]["brightness"], 30.0);
    assert_no_secret("state log", &contents, MODEL_TOKEN);
    assert_no_secret("state log", &contents, APP_KEY);
}

#[test]
fn state_log_uses_xdg_state_home_and_home_defaults() {
    let temp = TempDir::new("state-default");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);

    let xdg_root = temp.path().join("xdg");
    let xdg_text = xdg_root.to_string_lossy().into_owned();
    let data_root = temp.path().join("xdg-data");
    let data_text = data_root.to_string_lossy().into_owned();
    let xdg_env = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        ("XDG_STATE_HOME", &xdg_text),
        ("XDG_DATA_HOME", &data_text),
    ]);
    let args = host_args(&config, &bridge, None);
    let (code, _stdout, stderr) = run_capture(&args, "", &xdg_env, no_discovery);
    assert_eq!(code, 0, "xdg run failed: {stderr}");
    let xdg_log = xdg_root.join("hue-lights").join("state-updates.jsonl");
    let contents = std::fs::read_to_string(&xdg_log).expect("xdg log");
    let actions = assert_state_log_records(&parse_state_log(&contents));
    assert_eq!(actions[0], "session_started");
    assert!(actions.iter().any(|action| action == "seed_started"));
    assert!(actions.iter().any(|action| action == "seed_succeeded"));

    let home_root = temp.path().join("home");
    let home_text = home_root.to_string_lossy().into_owned();
    let home_env = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        ("HOME", &home_text),
    ]);
    let (code, _stdout, stderr) = run_capture(&args, "", &home_env, no_discovery);
    assert_eq!(code, 0, "home run failed: {stderr}");
    let home_log = home_root
        .join(".local")
        .join("state")
        .join("hue-lights")
        .join("state-updates.jsonl");
    let contents = std::fs::read_to_string(&home_log).expect("home log");
    let actions = assert_state_log_records(&parse_state_log(&contents));
    assert_eq!(actions[0], "session_started");
    assert!(actions.iter().any(|action| action == "seed_started"));
}

#[test]
fn one_shot_tool_roundtrip_uses_real_hue_tools() {
    let temp = TempDir::new("tool-roundtrip");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let handler_log = log_path.clone();
    let model = MockOpenAi::start(move |index, _| match index {
        0 => {
            wait_for_log_contains(
                &handler_log,
                "\"listener_connected\"",
                Duration::from_secs(4),
            );
            ResponseSpec::sse(tool_call_events(&[("call_1", "hue_list_lights", "{}")]))
        }
        _ => ResponseSpec::sse(text_events("Listed the lights.", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("What lights are there?"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("Listed the lights."), "{stdout}");
    assert!(stdout.contains("[hue_list_lights]"), "{stdout}");
    assert!(stdout.contains("  {\"ok\":true"), "{stdout}");
    assert!(stdout.contains("[stats] tool step="), "{stdout}");
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("[stats] tool step=")
                && line.contains("hue_list_lights")
                && line.ends_with(" ok")),
        "{stdout}"
    );
    assert!(stdout.contains("[stats] assistant step="), "{stdout}");
    assert!(!stdout.contains("[stats] summary"), "{stdout}");
    assert!(!stdout.contains("[I]> "), "{stdout}");
    assert!(!stdout.contains("hue-harness: tool"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);

    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let first = requests[0].json();
    let first_tools = first["tools"].as_array().expect("tools");
    assert_model_tool_definitions(first_tools);
    let second_messages = requests[1].messages();
    let tool_message = second_messages
        .iter()
        .find(|message| message["role"] == "tool")
        .expect("tool result message");
    let tool_content = tool_message["content"].as_str().expect("tool content");
    assert!(tool_content.contains("\"ok\":true"));
    assert!(tool_content.contains("Zed Desk"));
    assert!(tool_content.contains("light-a"));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 1);
    let metrics_path = temp.path().join(METRICS_LOG_FILE);
    let metrics_contents = std::fs::read_to_string(&metrics_path).expect("tool metrics");
    let metrics_lines: Vec<&str> = metrics_contents.lines().collect();
    assert_eq!(metrics_lines.len(), 1);
    let metric: Value = serde_json::from_str(metrics_lines[0]).expect("metrics record");
    assert_eq!(metric["tool"], json!("hue_list_lights"));
    assert_eq!(metric["target_count"], json!(0));
    assert_eq!(metric["put_count"], json!(0));
    assert_eq!(metric["accept_ms"], json!(0));
    assert_eq!(metric["event_ms"], json!(0));
    assert!(metric["total_ms"].as_u64().is_some());
    assert_eq!(metric["outcome"], json!("ok"));
    assert_no_secret("tool metrics", &metrics_contents, MODEL_TOKEN);
    assert_no_secret("tool metrics", &metrics_contents, APP_KEY);
}

#[test]
fn one_shot_group_tools_reject_invalid_arguments_without_bridge_writes() {
    let temp = TempDir::new("group-validation");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[
            (
                "call_create",
                "hue_create_group",
                r#"{"kind":"zone","metadata":{"name":"Bad","archetype":"not_a_room"}}"#,
            ),
            (
                "call_update",
                "hue_update_group",
                r#"{"group":{"id":"room-living"},"metadata":{}}"#,
            ),
            (
                "call_delete",
                "hue_delete_group",
                r#"{"group":{"id":"room-living"},"unexpected":true}"#,
            ),
            (
                "call_members",
                "hue_set_group_members",
                r#"{"targets":[]}"#,
            ),
        ])),
        _ => ResponseSpec::sse(text_events("Rejected group arguments.", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("Check group arguments"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("Rejected group arguments."), "{stdout}");
    assert!(stdout.contains("[hue_create_group]"), "{stdout}");
    assert!(stdout.contains("[hue_update_group]"), "{stdout}");
    assert!(stdout.contains("[hue_delete_group]"), "{stdout}");
    assert!(stdout.contains("[hue_set_group_members]"), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);

    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let results: Vec<Value> = requests[1]
        .messages()
        .into_iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| {
            serde_json::from_str::<Value>(
                message["content"].as_str().expect("tool content"),
            )
            .expect("tool envelope JSON")
        })
        .collect();
    assert_eq!(results.len(), 4);
    for result in &results {
        assert_eq!(result["ok"], false, "{result}");
        assert_eq!(result["error"]["category"], "validation", "{result}");
        assert!(
            result["error"]["message"]
                .as_str()
                .is_some_and(|message| !message.is_empty()),
            "{result}"
        );
    }
    assert_eq!(bridge.state.count_requests("POST", "/clip/v2/resource/room"), 0);
    assert_eq!(bridge.state.count_requests("POST", "/clip/v2/resource/zone"), 0);
    assert_eq!(
        bridge.state.count_requests("PUT", "/clip/v2/resource/room/room-living"),
        0
    );
    assert_eq!(
        bridge.state.count_requests("DELETE", "/clip/v2/resource/room/room-living"),
        0
    );
}

#[test]
fn one_shot_build_info_tool_definition_and_explicit_config_path() {
    let temp = TempDir::new("build-info-explicit");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let handler_log = log_path.clone();
    let model = MockOpenAi::start(move |index, _| match index {
        0 => {
            wait_for_log_contains(
                &handler_log,
                "\"listener_connected\"",
                Duration::from_secs(4),
            );
            ResponseSpec::sse(tool_call_events(&[("call_1", "build_info", "{}")]))
        }
        _ => ResponseSpec::sse(text_events("Build info checked.", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("What build is this?"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("Build info checked."), "{stdout}");
    assert!(stdout.contains("[build_info]"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);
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
    assert_eq!(result["version"], json!(test_build_info::VERSION));
    assert_eq!(result["commit"], json!(test_build_info::COMMIT));
    assert_eq!(result["configPath"], json!(config.display().to_string()));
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
fn tool_error_continues_turn_and_reports_final_text() {
    let temp = TempDir::new("tool-error");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(move |index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[("call_1", "hue_get_light", "{}")])),
        _ => ResponseSpec::sse(text_events("Recovered.", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("Fetch a light"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("Recovered."), "{stdout}");
    assert_eq!(stdout.matches("Recovered.").count(), 1, "{stdout}");
    assert!(stdout.contains("[hue_get_light]"), "{stdout}");
    assert!(stdout.contains("\"ok\":false"), "{stdout}");
    assert!(stdout.contains("\"category\":\"validation\""), "{stdout}");
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("[stats] tool step=")
                && line.contains("hue_get_light")
                && line.ends_with(" error")),
        "{stdout}"
    );
    assert!(!stdout.contains("[stats] summary"), "{stdout}");
    assert!(!stdout.contains("hue-harness: tool"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let second_messages = requests[1].messages();
    let tool_message = second_messages
        .iter()
        .find(|message| message["role"] == "tool")
        .expect("tool result message");
    let tool_content = tool_message["content"].as_str().expect("tool content");
    assert!(tool_content.contains("\"ok\":false"));
    assert!(tool_content.contains("\"category\":\"validation\""));
    let metrics_contents =
        std::fs::read_to_string(temp.path().join(METRICS_LOG_FILE)).expect("tool metrics");
    let metric: Value =
        serde_json::from_str(metrics_contents.lines().next().expect("metrics line"))
            .expect("metrics record");
    assert_eq!(metric["tool"], json!("hue_get_light"));
    assert_eq!(metric["outcome"], json!("validation"));
}

#[test]
fn host_warns_and_continues_when_tool_metrics_log_cannot_open() {
    let temp = TempDir::new("metrics-open");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("logs").join("state.jsonl");
    std::fs::create_dir_all(log_path.parent().expect("log parent")).expect("log dir");
    let metrics_path = log_path.parent().expect("log parent").join(METRICS_LOG_FILE);
    std::fs::create_dir_all(&metrics_path).expect("block metrics path with directory");
    let model = MockOpenAi::start(|_, _| {
        ResponseSpec::sse(text_events("Still works.", "stop"))
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("hello"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("Still works."), "{stdout}");
    assert!(stderr.contains("tool metrics log unavailable"));
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);
    assert_eq!(model.request_count(), 1);
    let state_contents = std::fs::read_to_string(&log_path).expect("state log");
    assert!(state_contents.contains("seed_started"));
}

#[test]
fn one_shot_injects_snapshot_after_system_prompt_before_user_message() {
    let temp = TempDir::new("one-shot-snapshot");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|_, _| {
        ResponseSpec::sse(text_events("Hello from model", "stop"))
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("Explain"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("Hello from model"), "{stdout}");
    assert_eq!(stdout.matches("Hello from model").count(), 1, "{stdout}");
    assert!(stdout.contains("[stats] assistant step=1"), "{stdout}");
    assert!(stdout.contains("finish=stop"), "{stdout}");
    assert!(!stdout.contains("[stats] summary"), "{stdout}");
    assert!(!stdout.contains("[I]> "), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty());
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    let messages = requests[0].messages();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"], SYSTEM_PROMPT);
    assert_eq!(messages[1]["role"], "user");
    assert_eq!(messages[1]["content"], EXPECTED_SNAPSHOT);
    assert_eq!(messages[2]["role"], "user");
    assert_eq!(messages[2]["content"], "Explain");
    assert!(!stdout.contains("Lights:"));
    assert!(!stderr.contains("Lights:"));
    assert!(!stdout.contains("Scene Should Be Omitted"));
}

#[test]
fn repl_runs_multiple_turns_injects_snapshot_and_hides_context() {
    let temp = TempDir::new("repl");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|index, _| match index {
        0 => ResponseSpec::sse(text_events("first reply", "stop")),
        _ => ResponseSpec::sse(text_events("second reply", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) = run_capture(
        &args,
        "first question\nsecond question\n/exit\n",
        &env,
        no_discovery,
    );
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("first reply"), "{stdout}");
    assert!(stdout.contains("second reply"), "{stdout}");
    assert_eq!(stdout.matches("first reply").count(), 1, "{stdout}");
    assert_eq!(stdout.matches("second reply").count(), 1, "{stdout}");
    assert!(stdout.contains("[I]> "), "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=2 assistant_steps=2 tool_calls=0"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty());
    assert!(!stdout.contains("Lights:"));
    assert!(!stdout.contains("SYSTEM_PROMPT_SENTINEL"));
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let first_messages = requests[0].messages();
    assert_eq!(first_messages.len(), 3);
    assert_eq!(first_messages[0]["role"], "system");
    assert_eq!(first_messages[0]["content"], SYSTEM_PROMPT);
    assert_eq!(first_messages[1]["role"], "user");
    assert_eq!(first_messages[1]["content"], EXPECTED_SNAPSHOT);
    assert_eq!(first_messages[2]["role"], "user");
    assert_eq!(first_messages[2]["content"], "first question");

    let second_messages = requests[1].messages();
    assert_eq!(second_messages.len(), 5);
    assert_eq!(second_messages[0]["content"], SYSTEM_PROMPT);
    assert_eq!(second_messages[1]["content"], EXPECTED_SNAPSHOT);
    assert_eq!(second_messages[2]["role"], "user");
    assert_eq!(second_messages[2]["content"], "first question");
    assert_eq!(second_messages[3]["role"], "assistant");
    assert_eq!(second_messages[3]["content"], "first reply");
    assert_eq!(second_messages[4]["role"], "user");
    assert_eq!(second_messages[4]["content"], "second question");
    for request in &requests {
        let rendered = request.head.clone() + &String::from_utf8_lossy(&request.body);
        assert!(!rendered.contains("/exit"));
    }
}

#[test]
fn repl_quit_and_eof_are_graceful_and_do_not_preflight_model_requests() {
    let temp = TempDir::new("repl-eof");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|_, _| {
        ResponseSpec::sse(text_events("tail reply", "stop"))
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);

    let (code, stdout, stderr) = run_capture(&args, "/quit\n", &env, no_discovery);
    assert_eq!(code, 0);
    assert!(stdout.contains("[I]> "), "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=0 assistant_steps=0 tool_calls=0"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty());
    assert_eq!(model.request_count(), 0);

    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0);
    assert!(stdout.contains("[I]> "), "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=0 assistant_steps=0 tool_calls=0"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty());
    assert_eq!(model.request_count(), 0);

    let (code, stdout, stderr) =
        run_capture(&args, "tail without newline", &env, no_discovery);
    assert_eq!(code, 0);
    assert!(stdout.contains("tail reply"), "{stdout}");
    assert_eq!(stdout.matches("tail reply").count(), 1, "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=1 assistant_steps=1 tool_calls=0"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty());
    assert_eq!(model.request_count(), 1);
}

#[test]
fn repl_turn_error_writes_stderr_redacted_and_continues() {
    let temp = TempDir::new("repl-error");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|index, _| match index {
        0 => ResponseSpec::status(
            "500 Internal Server Error",
            json!({"error": format!("upstream rejected {MODEL_TOKEN}")}),
        ),
        _ => ResponseSpec::sse(text_events("Recovered.", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) = run_capture(
        &args,
        "first\ntwo\n",
        &env,
        no_discovery,
    );
    assert_eq!(code, 0);
    assert!(stdout.contains("Recovered."), "{stdout}");
    assert_eq!(stdout.matches("Recovered.").count(), 1, "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=1 assistant_steps=1 tool_calls=0"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.contains("hue-harness: HTTP 500"), "{stderr}");
    assert!(stderr.contains("upstream rejected"), "{stderr}");
    assert!(!stderr.contains(MODEL_TOKEN), "{stderr}");
    assert!(!stderr.contains("\x1b["), "{stderr}");
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_eq!(model.request_count(), 2);
}

#[test]
fn streaming_text_is_written_before_turn_completes() {
    let temp = TempDir::new("streaming");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let stdout = SharedBuffer::new();
    let stderr = SharedBuffer::new();
    let stdout_probe = stdout.clone();
    let gate_ran = Arc::new(AtomicBool::new(false));
    let gate_ran_inner = gate_ran.clone();
    let model = MockOpenAi::start(move |_, _| {
        let probe = stdout_probe.clone();
        let ran = gate_ran_inner.clone();
        let gate: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            wait_until(
                "streamed first chunk",
                Duration::from_secs(4),
                || probe.text().contains("First chunk"),
            );
            ran.store(true, Ordering::SeqCst);
        });
        ResponseSpec::sse_gated(
            vec![
                json!({"choices": [{"index": 0, "delta": {"content": "First chunk"}}]}),
                json!({"choices": [{"index": 0, "delta": {"content": " second part"}}]}),
                json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
            ],
            gate,
        )
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("stream"));
    let mut streams = HostStreams::new(
        Box::new(Cursor::new(Vec::new())),
        SharedWriter::new(Box::new(stdout.clone())),
        SharedWriter::new(Box::new(stderr.clone())),
    );
    let code = run_host(&args, &env, no_discovery, &mut streams);
    assert_eq!(code, 0, "host failed: {}", stderr.text());
    let output = stdout.text();
    assert!(output.contains("First chunk"), "{output}");
    assert!(output.contains("First chunk second part"), "{output}");
    assert!(output.contains("[stats] assistant step=1"), "{output}");
    assert!(!output.contains("[stats] summary"), "{output}");
    assert!(!output.contains("[I]> "), "{output}");
    assert!(!output.contains("\x1b["), "{output}");
    assert!(stderr.text().is_empty(), "{}", stderr.text());
    assert!(gate_ran.load(Ordering::SeqCst));
    assert_eq!(model.request_count(), 1);
}

#[test]
fn snapshot_overflow_fails_startup_without_truncation_or_model_request() {
    let temp = TempDir::new("overflow");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let spec = ConfigSpec {
        base_url: model.base_url(),
        api_token: MODEL_TOKEN,
        system_prompt: SYSTEM_PROMPT,
        context_window_tokens: 160,
        reserved_output_tokens: 32,
        safety_margin_tokens: 16,
        max_tool_output_bytes: 1024,
        max_tool_rounds: 2,
    };
    let config = write_config(&temp, "config.json", &spec);
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("hello"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("startup failed"));
    assert!(stderr.contains("initial context requires"));
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_eq!(model.request_count(), 0);
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 1);
}

#[test]
fn seed_failure_fails_startup_fast_and_logs_seed_records() {
    let temp = TempDir::new("seed-failure");
    let bridge = TestBridge::start(snapshot_resources());
    bridge.state.fail_next_seeds(5);
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("hello"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("startup failed"));
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_eq!(model.request_count(), 0);
    assert_eq!(bridge.state.stream_connects(), 0);
    let contents = std::fs::read_to_string(&log_path).expect("state log");
    let actions = assert_state_log_records(&parse_state_log(&contents));
    assert_eq!(actions[0], "session_started");
    assert_eq!(actions[1], "seed_started");
    assert!(actions.iter().any(|action| action == "seed_failed"));
}

#[test]
fn color_role_parity_maps_config_colors_and_plain_non_tty() {
    let temp = TempDir::new("color-parity");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|index, _| match index {
        0 | 2 => {
            let mut events = vec![json!({
                "choices": [{"index": 0, "delta": {"reasoning_content": "Think plan"}}]
            })];
            events.extend(tool_call_events(&[(
                "call_1",
                "hue_get_light",
                r#"{"id":"light-a"}"#,
            )]));
            ResponseSpec::sse(events)
        }
        _ => ResponseSpec::sse(text_events("Answer text", "stop")),
    });
    let spec = default_spec(model.base_url());
    let config = write_colored_config(&temp, "config.json", &spec);
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);

    let (code, stdout, stderr) = run_capture_ttys(&args, "inspect\n/exit\n", &env, no_discovery, true);
    assert_eq!(code, 0, "tty host failed: {stderr}");
    assert!(stdout.contains("\x1b[38;5;16m[I]> \x1b[0m"), "{stdout:?}");
    assert!(stdout.contains("\x1b[38;5;196mThink plan\x1b[0m"), "{stdout:?}");
    assert!(
        stdout.contains("\x1b[38;5;21m[hue_get_light] {\"id\":\"light-a\"}\x1b[0m"),
        "{stdout:?}"
    );
    assert!(stdout.contains("\x1b[38;5;16m  {\"ok\":true"), "{stdout:?}");
    assert!(stdout.contains("\x1b[38;5;46mAnswer text\x1b[0m"), "{stdout:?}");
    assert!(stdout.contains("\x1b[38;5;16m[stats] tool step=2"), "{stdout:?}");
    assert!(stdout.contains("\x1b[38;5;16m[stats] assistant step=1"), "{stdout:?}");
    assert!(stdout.contains("\x1b[38;5;16m[stats] assistant step=3"), "{stdout:?}");
    assert!(stdout.contains("\x1b[38;5;16m[stats] summary"), "{stdout:?}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);

    let (code, stdout, stderr) = run_capture_ttys(
        &args,
        "inspect\n/exit\n",
        &env,
        no_discovery,
        false,
    );
    assert_eq!(code, 0, "plain host failed: {stderr}");
    assert!(!stdout.contains("\x1b["), "{stdout:?}");
    assert!(stdout.contains("[I]> "), "{stdout:?}");
    assert!(stdout.contains("Think plan"), "{stdout:?}");
    assert!(
        stdout.contains("[hue_get_light] {\"id\":\"light-a\"}\n"),
        "{stdout:?}"
    );
    assert!(stdout.contains("  {\"ok\":true"), "{stdout:?}");
    assert!(stdout.contains("Answer text"), "{stdout:?}");
    assert!(stdout.contains("[stats] tool step=2 hue_get_light"), "{stdout:?}");
    assert!(stdout.contains("[stats] summary"), "{stdout:?}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 2);
    assert_eq!(model.request_count(), 4);
}

#[test]
fn notification_block_uses_shared_notification_color_on_tty_and_plain_output() {
    let temp = TempDir::new("notification-color");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let data_root = temp.path().join("xdg-data");
    seed_scheduler_notification(
        &data_root,
        1_000,
        2_000,
        "req-notify-color",
        &format!("Colored notification token {MODEL_TOKEN} key {APP_KEY}"),
        json!({"detail": format!("token {MODEL_TOKEN}")}),
    );
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("Color handled.", "stop")));
    let config = write_colored_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) = run_capture_ttys(&args, "hello\n", &env, no_discovery, true);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("Color handled."), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert!(
        stdout.contains("\x1b[38;5;201m[notification] Colored notification"),
        "{stdout:?}"
    );
    assert!(
        stdout.contains("\x1b[38;5;201m{\"id\":\"notification-"),
        "{stdout:?}"
    );
    assert!(stdout.contains("\u{00b7} 1970-01-01T00:00:02.000Z\x1b[0m"), "{stdout:?}");
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);

    seed_scheduler_notification(
        &data_root,
        3_000,
        4_000,
        "req-notify-color-plain",
        &format!("Colored notification token {MODEL_TOKEN} key {APP_KEY}"),
        json!({"detail": format!("token {MODEL_TOKEN}")}),
    );
    let plain_model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("Plain handled.", "stop")));
    let plain_config = write_colored_config(
        &temp,
        "plain.json",
        &default_spec(plain_model.base_url()),
    );
    let plain_args = host_args(&plain_config, &bridge, None);
    let (code, stdout, stderr) = run_capture(&plain_args, "", &env, no_discovery);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("Plain handled."), "{stdout}");
    assert!(stdout.contains("[notification] Colored notification"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout:?}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);
}

#[test]
fn invalid_config_color_fails_startup_with_shared_error() {
    let temp = TempDir::new("color-invalid");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let config = write_colored_config(&temp, "config.json", &default_spec(model.base_url()));
    patch_config(&config, "textColor", json!("#12345"));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("hello"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("startup failed"), "{stderr}");
    assert!(stderr.contains("invalid config"), "{stderr}");
    assert!(stderr.contains("textColor"), "{stderr}");
    assert!(stderr.contains("#RRGGBB"), "{stderr}");
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);
    assert_eq!(model.request_count(), 0);
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 0);
}

#[test]
fn rendering_parity_reasoning_tool_sections_stats_and_summary() {
    let temp = TempDir::new("render-parity");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|index, _| match index {
        0 => {
            let mut events = vec![
                json!({"choices": [{"index": 0, "delta": {"reasoning_content": "plan "}}]}),
                json!({"choices": [{"index": 0, "delta": {"reasoning_content": "light"}}]}),
            ];
            events.extend(tool_call_events(&[(
                "call_1",
                "hue_get_light",
                r#"{"id":"light-a"}"#,
            )]));
            events.push(usage_event(10, 2));
            ResponseSpec::sse(events)
        }
        _ => {
            let mut events = text_events("answer text", "stop");
            events.push(usage_event(20, 4));
            ResponseSpec::sse(events)
        }
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) = run_capture(&args, "inspect\n/exit\n", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(
        stdout.starts_with("[I]> \n\nplan light\n\n[stats] assistant step=1"),
        "{stdout:?}"
    );
    assert!(stdout.contains("\n\n[hue_get_light] {\"id\":\"light-a\"}\n"), "{stdout:?}");
    assert!(stdout.contains("\n  {\"ok\":true"), "{stdout:?}");
    assert!(stdout.contains("\n\n[stats] tool step=2 hue_get_light"), "{stdout:?}");
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("[stats] tool step=2 hue_get_light")
                && line.ends_with(" ok")),
        "{stdout:?}"
    );
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("[stats] assistant step=1")
                && line.contains("finish=tool_calls")),
        "{stdout:?}"
    );
    assert!(stdout.contains("\n\nanswer text"), "{stdout:?}");
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("[stats] assistant step=3")
                && line.contains("finish=stop")),
        "{stdout:?}"
    );
    let reasoning_at = stdout.find("plan light").expect("reasoning");
    let tool_at = stdout.find("[hue_get_light]").expect("tool call");
    let answer_at = stdout.find("answer text").expect("answer");
    assert!(reasoning_at < tool_at && tool_at < answer_at, "{stdout:?}");
    assert!(stdout.contains("\n\n[stats] summary wall="), "{stdout:?}");
    assert!(
        stdout.contains("turns=1 assistant_steps=2 tool_calls=1"),
        "{stdout:?}"
    );
    assert!(
        stdout.contains("in=30 cached=0 uncached=30 out=6 reasoning=0 total=36"),
        "{stdout:?}"
    );
    assert!(
        stdout.contains("[stats] tools hue_get_light x1"),
        "{stdout:?}"
    );
    assert_eq!(stdout.matches("[I]> ").count(), 2, "{stdout:?}");
    assert!(!stdout.contains("\x1b["), "{stdout:?}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 1);
}

#[test]
fn one_shot_rendering_parity_has_stats_without_prompt_or_summary() {
    let temp = TempDir::new("render-one-shot");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|index, _| match index {
        0 => {
            let mut events = vec![json!({
                "choices": [{"index": 0, "delta": {"reasoning_content": "plan light"}}]
            })];
            events.extend(tool_call_events(&[(
                "call_1",
                "hue_get_light",
                r#"{"id":"light-a"}"#,
            )]));
            ResponseSpec::sse(events)
        }
        _ => ResponseSpec::sse(text_events("answer text", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("inspect"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(
        stdout.starts_with("plan light\n\n[stats] assistant step=1"),
        "{stdout:?}"
    );
    assert!(stdout.contains("\n  {\"ok\":true"), "{stdout:?}");
    assert!(stdout.contains("\n\n[stats] tool step=2 hue_get_light"), "{stdout:?}");
    assert!(stdout.contains("\n\nanswer text"), "{stdout:?}");
    assert!(stdout.contains("[stats] assistant step=1"), "{stdout:?}");
    assert!(stdout.contains("[stats] assistant step=3"), "{stdout:?}");
    assert!(!stdout.contains("[stats] summary"), "{stdout:?}");
    assert!(!stdout.contains("[I]> "), "{stdout:?}");
    assert!(!stdout.contains("\x1b["), "{stdout:?}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(model.request_count(), 2);
}

#[test]
fn repl_clear_command_continues_without_turn_side_effects() {
    let temp = TempDir::new("repl-clear");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("clear reply", "stop")));
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) =
        run_capture(&args, "/clear\nhello\n/quit\n", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("clear reply"), "{stdout:?}");
    assert!(stdout.contains("[stats] summary"), "{stdout:?}");
    assert!(
        stdout.contains("turns=1 assistant_steps=1 tool_calls=0"),
        "{stdout:?}"
    );
    assert!(!stdout.contains("\x1b["), "{stdout:?}");
    assert!(stderr.is_empty(), "{stderr}");
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    let last = requests[0].messages().pop().expect("last message");
    assert_eq!(last["role"], "user");
    assert_eq!(last["content"], "hello");
}

#[test]
fn redaction_parity_streams_tool_arguments_errors_and_state_log() {
    let temp = TempDir::new("redaction-parity");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let split_app = APP_KEY.len() / 2;
    let split_token = MODEL_TOKEN.len() / 2;
    let tool_arguments = format!("{{\"id\":\"{MODEL_TOKEN} {APP_KEY}\"}}");
    let model = MockOpenAi::start(move |index, _| match index {
        0 => ResponseSpec::status(
            "500 Internal Server Error",
            json!({"error": format!("upstream rejected {MODEL_TOKEN} {APP_KEY}")}),
        ),
        1 => ResponseSpec::sse(tool_call_events(&[(
            "call_secret",
            "hue_get_light",
            &tool_arguments,
        )])),
        _ => ResponseSpec::sse(vec![
            json!({
                "choices": [{
                    "index": 0,
                    "delta": {"reasoning_content": format!("thinking {}", &APP_KEY[..split_app])}
                }]
            }),
            json!({
                "choices": [{
                    "index": 0,
                    "delta": {"reasoning_content": format!("{} done", &APP_KEY[split_app..])}
                }]
            }),
            json!({
                "choices": [{
                    "index": 0,
                    "delta": {"content": format!("alpha {}", &MODEL_TOKEN[..split_token])}
                }]
            }),
            json!({
                "choices": [{
                    "index": 0,
                    "delta": {"content": format!("{} omega", &MODEL_TOKEN[split_token..])}
                }]
            }),
            json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
        ]),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) =
        run_capture(&args, "first\nsecond\n/exit\n", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(
        stdout.contains("[hue_get_light] {\"id\":\"[REDACTED] [REDACTED]\"}"),
        "{stdout:?}"
    );
    assert!(stdout.contains("thinking [REDACTED] done"), "{stdout:?}");
    assert!(stdout.contains("alpha [REDACTED] omega"), "{stdout:?}");
    assert!(stderr.contains("hue-harness: HTTP 500"), "{stderr:?}");
    assert!(stderr.contains("upstream rejected"), "{stderr:?}");
    assert!(stderr.contains("[REDACTED]"), "{stderr:?}");
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);
    let contents = std::fs::read_to_string(&log_path).expect("state log");
    let actions = assert_state_log_records(&parse_state_log(&contents));
    assert!(actions.iter().any(|action| action == "seed_succeeded"));
    assert_no_secret("state log", &contents, MODEL_TOKEN);
    assert_no_secret("state log", &contents, APP_KEY);
    assert_eq!(model.request_count(), 3);
}

#[test]
fn redaction_parity_startup_errors_and_tool_history() {
    let temp = TempDir::new("redaction-startup");
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let env = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
    ]);
    let args = vec!["--config".to_owned(), config.display().to_string()];
    let (code, stdout, stderr) = run_capture(&args, "", &env, move || async move {
        Err(HueError::discovery(format!(
            "no bridge answered for {APP_KEY} {MODEL_TOKEN}"
        )))
    });
    assert_eq!(code, 1);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("startup failed"), "{stderr}");
    assert!(stderr.contains("no bridge answered"), "{stderr}");
    assert!(stderr.contains("[REDACTED] [REDACTED]"), "{stderr}");
    assert_no_secret("stderr", &stderr, APP_KEY);
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_eq!(model.request_count(), 0);
}

#[test]
fn tool_results_are_redacted_before_model_history_and_display() {
    let temp = TempDir::new("redaction-tool-history");
    let mut resources = snapshot_resources();
    let mut light = light_resource_json(
        "light-secret",
        &format!("Lamp {APP_KEY}"),
        true,
        Some(50.0),
        None,
        None,
    );
    light["metadata"]["archetype"] = json!("desk_lamp");
    resources.push(light);
    let bridge = TestBridge::start(resources);
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[(
            "call_secret_light",
            "hue_get_light",
            r#"{"id":"light-secret"}"#,
        )])),
        _ => ResponseSpec::sse(text_events("Read redacted light.", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("Read the light"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("[hue_get_light] {\"id\":\"light-secret\"}"), "{stdout:?}");
    assert!(stdout.contains("  {\"ok\":true"), "{stdout:?}");
    assert!(stdout.contains("[REDACTED]"), "{stdout:?}");
    assert_no_secret("stdout", &stdout, APP_KEY);
    assert_no_secret("stderr", &stderr, APP_KEY);
    assert!(stderr.is_empty(), "{stderr}");
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        let messages = serde_json::to_string(&request.messages()).expect("messages JSON");
        assert_no_secret("model messages", &messages, APP_KEY);
    }
    let tool_message = requests[1]
        .messages()
        .into_iter()
        .find(|message| message["role"] == "tool")
        .expect("tool message");
    let content = tool_message["content"].as_str().expect("tool content");
    assert!(content.contains("\"ok\":true"), "{content}");
    assert!(content.contains("[REDACTED]"), "{content}");
    assert_no_secret("tool history", content, APP_KEY);
    let log_contents = std::fs::read_to_string(&log_path).expect("state log");
    assert!(log_contents.contains("seed_succeeded"), "{log_contents}");
    assert!(log_contents.contains("[REDACTED]"), "{log_contents}");
    assert_no_secret("state log", &log_contents, APP_KEY);
}

#[test]
fn scheduler_notifications_drain_at_idle_acknowledge_and_redact() {
    let temp = TempDir::new("scheduler-notify-drain");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let data_root = temp.path().join("xdg-data");
    let (job_one, notification_one) = seed_scheduler_notification(
        &data_root,
        1_000,
        2_000,
        "req-host-notify-1",
        &format!(
            "First scheduled notification body token {MODEL_TOKEN} key {APP_KEY}"
        ),
        json!({
            "detail": format!("token {MODEL_TOKEN} key {APP_KEY}"),
            "nested": {"key": APP_KEY},
        }),
    );
    let (job_two, notification_two) = seed_scheduler_notification(
        &data_root,
        3_000,
        4_000,
        "req-host-notify-2",
        "Second scheduled notification body.",
        json!({"detail": "plain metadata"}),
    );
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("Batch handled.", "stop")));
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("Batch handled."), "{stdout}");
    assert_eq!(stdout.matches("Batch handled.").count(), 1, "{stdout}");
    assert!(stdout.contains("turns=1"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);
    assert_eq!(model.request_count(), 1);
    let request = &model.requests()[0];
    let messages = request.messages();
    let synthetic: Vec<String> = messages
        .iter()
        .filter_map(|message| message["content"].as_str())
        .filter(|content| content.contains("[synthetic_event"))
        .map(str::to_owned)
        .collect();
    assert_eq!(synthetic.len(), 2, "{synthetic:?}");
    assert!(synthetic[0].contains(&notification_one), "{synthetic:?}");
    assert!(synthetic[0].contains(&job_one), "{synthetic:?}");
    assert!(synthetic[0].contains("First scheduled notification body"), "{synthetic:?}");
    assert!(!synthetic[0].contains(&notification_two), "{synthetic:?}");
    assert!(synthetic[1].contains(&notification_two), "{synthetic:?}");
    assert!(synthetic[1].contains(&job_two), "{synthetic:?}");
    assert!(synthetic[1].contains("Second scheduled notification body"), "{synthetic:?}");
    assert!(!synthetic[1].contains(&notification_one), "{synthetic:?}");
    let first_banner = stdout
        .find("[notification] First scheduled notification body")
        .expect("first banner");
    let second_banner = stdout
        .find("[notification] Second scheduled notification body")
        .expect("second banner");
    assert!(first_banner < second_banner, "{stdout}");
    assert!(stdout.contains("\u{00b7} 1970-01-01T00:00:02.000Z"), "{stdout}");
    assert!(stdout.contains("\u{00b7} 1970-01-01T00:00:04.000Z"), "{stdout}");
    let frame_lines: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with("{\"id\":\"notification-"))
        .collect();
    assert_eq!(frame_lines.len(), 2, "{stdout}");
    for line in &frame_lines {
        let frame: Value = serde_json::from_str(line).expect("notification frame JSON");
        assert_eq!(frame["source"], json!("hue-scheduler"));
        assert_eq!(frame["kind"], json!("scheduled_job_terminal"));
        assert!(frame["metadata"]["completed_at"].is_string(), "{line}");
        assert!(!line.contains(MODEL_TOKEN), "{line}");
        assert!(!line.contains(APP_KEY), "{line}");
    }
    assert!(frame_lines[0].contains(&notification_one), "{:?}", frame_lines);
    assert!(frame_lines[1].contains(&notification_two), "{:?}", frame_lines);
    let body = String::from_utf8_lossy(&request.body);
    assert!(!body.contains(MODEL_TOKEN), "{body}");
    assert!(!body.contains(APP_KEY), "{body}");
    assert!(body.contains("[REDACTED]"), "{body}");
    let data = SchedulerStore::new(scheduler_store_path_for(&data_root))
        .load()
        .expect("load scheduler store");
    assert_eq!(data.notifications().len(), 2);
    for notification_id in [&notification_one, &notification_two] {
        let notification = data
            .notifications()
            .iter()
            .find(|notification| notification.notification_id() == notification_id)
            .expect("notification retained");
        assert!(notification.is_delivered(), "{notification_id}");
        assert!(
            notification.delivered_at_ms().expect("delivered timestamp")
                >= notification.created_at_ms()
        );
    }
    for job_id in [&job_one, &job_two] {
        assert_eq!(
            data.job(job_id).expect("job retained").status(),
            JobStatus::Terminal(TerminalStatus::Fired)
        );
    }

    let restart_model = MockOpenAi::start(|_, _| {
        ResponseSpec::sse(text_events("Acknowledged notifications must not replay.", "stop"))
    });
    let restart_config =
        write_config(&temp, "restart.json", &default_spec(restart_model.base_url()));
    let restart_args = host_args(&restart_config, &bridge, None);
    let (restart_code, restart_stdout, restart_stderr) =
        run_capture(&restart_args, "/exit\n", &env, no_discovery);
    assert_eq!(restart_code, 0, "{restart_stderr}");
    assert_eq!(restart_model.request_count(), 0);
    assert!(
        !restart_stdout.contains("Acknowledged notifications must not replay."),
        "{restart_stdout}"
    );
    assert!(restart_stderr.is_empty(), "{restart_stderr}");

    let state_log = std::fs::read_to_string(&log_path).expect("state log");
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);
    assert_no_secret("state log", &state_log, MODEL_TOKEN);
    assert_no_secret("state log", &state_log, APP_KEY);
}

#[test]
fn failed_scheduler_notification_turn_stays_pending_for_retry() {
    let temp = TempDir::new("scheduler-notify-retry");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let data_root = temp.path().join("xdg-data");
    let (job_id, notification_id) = seed_scheduler_notification(
        &data_root,
        1_000,
        2_000,
        "req-host-notify-retry",
        &format!("Retryable notification token {MODEL_TOKEN} key {APP_KEY}"),
        json!({"detail": format!("token {MODEL_TOKEN}")}),
    );
    let failed_model = MockOpenAi::start(|_, _| {
        ResponseSpec::status(
            "500 Internal Server Error",
            json!({"error": "upstream unavailable"}),
        )
    });
    let failed_config = write_config(
        &temp,
        "failed.json",
        &default_spec(failed_model.base_url()),
    );
    let env = host_env(&log_path);
    let args = host_args(&failed_config, &bridge, None);
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("HTTP 500"), "{stderr}");
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);
    assert_eq!(failed_model.request_count(), 1);
    assert!(!stdout.contains("Recovered notice."), "{stdout}");
    let data = SchedulerStore::new(scheduler_store_path_for(&data_root))
        .load()
        .expect("load scheduler store after failure");
    let notification = data
        .notifications()
        .iter()
        .find(|notification| notification.notification_id() == notification_id)
        .expect("pending notification");
    assert!(!notification.is_delivered());
    assert_eq!(
        data.job(&job_id).expect("job").status(),
        JobStatus::Terminal(TerminalStatus::Fired)
    );

    let retry_model = MockOpenAi::start(|_, _| {
        ResponseSpec::sse(text_events("Recovered notice.", "stop"))
    });
    let retry_config = write_config(
        &temp,
        "retry.json",
        &default_spec(retry_model.base_url()),
    );
    let retry_args = host_args(&retry_config, &bridge, None);
    let (code, stdout, stderr) = run_capture(&retry_args, "", &env, no_discovery);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("Recovered notice."), "{stdout}");
    assert_eq!(stdout.matches("Recovered notice.").count(), 1, "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);
    assert_eq!(retry_model.request_count(), 1);
    let retry_body = String::from_utf8_lossy(&retry_model.requests()[0].body).into_owned();
    assert!(!retry_body.contains(MODEL_TOKEN), "{retry_body}");
    assert!(!retry_body.contains(APP_KEY), "{retry_body}");
    assert!(retry_body.contains("[REDACTED]"), "{retry_body}");
    let data = SchedulerStore::new(scheduler_store_path_for(&data_root))
        .load()
        .expect("load scheduler store after retry");
    let notification = data
        .notifications()
        .iter()
        .find(|notification| notification.notification_id() == notification_id)
        .expect("delivered notification");
    assert!(notification.is_delivered());
}

#[test]
fn scheduler_notification_turn_can_call_tools() {
    let temp = TempDir::new("scheduler-notify-tools");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let data_root = temp.path().join("xdg-data");
    let (_job_id, notification_id) = seed_scheduler_notification(
        &data_root,
        1_000,
        2_000,
        "req-host-notify-tools",
        "Notification that needs a tool call.",
        json!({}),
    );
    let model = MockOpenAi::start(|index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[(
            "call-build-info",
            "build_info",
            "{}",
        )])),
        _ => ResponseSpec::sse(text_events("Called build info.", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("Called build info."), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(model.request_count(), 2);
    let second_messages = model.requests()[1].messages();
    let tool_content = second_messages
        .iter()
        .filter(|message| message["role"] == "tool")
        .filter_map(|message| message["content"].as_str())
        .next()
        .expect("tool result content");
    assert!(tool_content.contains(test_build_info::VERSION), "{tool_content}");
    let data = SchedulerStore::new(scheduler_store_path_for(&data_root))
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
fn failed_acknowledgement_surfaces_through_libharness_without_losing_pending_notification() {
    let temp = TempDir::new("scheduler-notify-ack-failure");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let data_root = temp.path().join("xdg-data");
    let (_job_id, notification_id) = seed_scheduler_notification(
        &data_root,
        1_000,
        2_000,
        "req-notify-ack-failure",
        "Ack failure notification.",
        json!({}),
    );
    let scheduler_path = scheduler_store_path_for(&data_root);
    let lock_path = SchedulerStore::new(&scheduler_path).store_lock_path();
    let lock_thread: Arc<Mutex<Option<thread::JoinHandle<()>>>> = Arc::new(Mutex::new(None));
    let lock_thread_for_handler = Arc::clone(&lock_thread);
    let model = MockOpenAi::start(move |_, _| {
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_path)
            .expect("open scheduler lock");
        assert_eq!(
            unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(3_000));
            unsafe {
                libc::flock(lock_file.as_raw_fd(), libc::LOCK_UN);
            }
            drop(lock_file);
        });
        *lock_thread_for_handler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle);
        ResponseSpec::sse(text_events("Step succeeded.", "stop"))
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    if let Some(handle) = lock_thread
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
    {
        handle.join().expect("join lock thread");
    }
    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.contains("Step succeeded."), "{stdout}");
    assert!(stderr.contains("hue-harness:"), "{stderr}");
    assert!(stderr.contains("acknowledge"), "{stderr}");
    assert!(
        stderr.contains("external message acknowledge callback returned 1"),
        "{stderr}"
    );
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);
    assert_eq!(model.request_count(), 1);
    let data = SchedulerStore::new(&scheduler_path)
        .load()
        .expect("load scheduler store");
    let notification = data
        .notifications()
        .iter()
        .find(|notification| notification.notification_id() == notification_id)
        .expect("pending notification");
    assert!(!notification.is_delivered());
}

#[test]
fn startup_failure_does_not_acknowledge_scheduler_notification() {
    let temp = TempDir::new("scheduler-notify-startup");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let log_path = temp.path().join("state.jsonl");
    let data_root = temp.path().join("xdg-data");
    let (_job_id, notification_id) = seed_scheduler_notification(
        &data_root,
        1_000,
        2_000,
        "req-host-notify-startup",
        "Pending notification before failed startup.",
        json!({}),
    );
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let data_text = data_root.to_string_lossy().into_owned();
    let env = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
        ("XDG_DATA_HOME", &data_text),
    ]);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) = run_capture(&args, "/quit\n", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("HUE_APPLICATION_KEY"), "{stderr}");
    assert_eq!(model.request_count(), 0);
    let data = SchedulerStore::new(scheduler_store_path_for(&data_root))
        .load()
        .expect("load scheduler store");
    let notification = data
        .notifications()
        .iter()
        .find(|notification| notification.notification_id() == notification_id)
        .expect("pending notification");
    assert!(!notification.is_delivered());
}

struct InboxClock(u64);

impl SchedulerClock for InboxClock {
    fn now_ms(&self) -> u64 {
        self.0
    }
}

fn read_wake_byte(fd: i32) -> Option<u8> {
    let mut byte = [0u8; 1];
    let read = unsafe { libc::read(fd, byte.as_mut_ptr().cast(), 1) };
    (read == 1).then_some(byte[0])
}

#[test]
fn scheduler_inbox_batches_oldest_first_once_until_acknowledged() {
    let temp = TempDir::new("inbox-batch");
    let data_root = temp.path().join("xdg-data");
    let (_, second) = seed_scheduler_notification(
        &data_root,
        5_000,
        6_000,
        "req-inbox-2",
        "Second notification.",
        json!({}),
    );
    let (_, first) = seed_scheduler_notification(
        &data_root,
        1_000,
        2_000,
        "req-inbox-1",
        "First notification.",
        json!({}),
    );
    let store = SchedulerStore::new(scheduler_store_path_for(&data_root));
    let inbox = SchedulerInbox::new(store.clone(), Arc::new(InboxClock(10_000)));
    let batch = inbox.pending_batch().expect("pending batch");
    let ids: Vec<&str> = batch
        .iter()
        .map(|notification| notification.notification_id())
        .collect();
    assert_eq!(ids, vec![first.as_str(), second.as_str()]);
    let one = inbox
        .next_pending()
        .expect("next pending")
        .expect("first pending");
    assert_eq!(one.notification_id(), first);
    let two = inbox
        .next_pending()
        .expect("next pending")
        .expect("second pending");
    assert_eq!(two.notification_id(), second);
    assert!(inbox.next_pending().expect("next pending").is_none());
    assert!(inbox.next_pending().expect("next pending").is_none());
    let error = inbox
        .acknowledge("notification-missing")
        .expect_err("missing notification acknowledgement must fail");
    assert!(error.to_string().contains("notification-missing"), "{error}");
    assert!(inbox.next_pending().expect("next pending").is_none());
    assert_eq!(inbox.pending_batch().expect("pending batch").len(), 2);
    inbox.acknowledge(&first).expect("acknowledge first");
    let data = store.load().expect("load store");
    let first_record = data
        .notifications()
        .iter()
        .find(|notification| notification.notification_id() == first)
        .expect("first notification");
    assert!(first_record.is_delivered());
    let second_record = data
        .notifications()
        .iter()
        .find(|notification| notification.notification_id() == second)
        .expect("second notification");
    assert!(!second_record.is_delivered());
    assert_eq!(first_record.delivered_at_ms(), Some(10_000));
    assert!(inbox.next_pending().expect("next pending").is_none());
    let remaining = inbox.pending_batch().expect("pending batch");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].notification_id(), second);
    inbox.clear_injected();
    let again = inbox
        .next_pending()
        .expect("next pending")
        .expect("redelivered after clear");
    assert_eq!(again.notification_id(), second);
    inbox.acknowledge(&second).expect("acknowledge second");
    assert!(inbox.pending_batch().expect("pending batch").is_empty());
    assert!(inbox.next_pending().expect("next pending").is_none());
}

#[test]
fn scheduler_inbox_refreshes_hint_and_wake_fd_for_new_admissions_and_ack() {
    let temp = TempDir::new("inbox-wake");
    let data_root = temp.path().join("xdg-data");
    let scheduler_path = scheduler_store_path_for(&data_root);
    std::fs::create_dir_all(scheduler_path.parent().expect("scheduler parent"))
        .expect("scheduler dir");
    let store = SchedulerStore::new(&scheduler_path);
    let inbox = SchedulerInbox::new(store.clone(), Arc::new(InboxClock(10_000)));
    assert!(store.load().expect("initial load").notifications().is_empty());
    assert!(!store.has_pending_notifications_hint());
    let mut fds = [-1_i32; 2];
    assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK) }, 0);
    store.set_notification_wake_fd(fds[1]);
    assert!(read_wake_byte(fds[0]).is_none());
    let (_job_id, notification_id) = admit_scheduler_notification(
        &store,
        1_000,
        2_000,
        "req-inbox-wake",
        "Wake notification.",
        json!({}),
    );
    assert!(store.has_pending_notifications_hint());
    assert_eq!(read_wake_byte(fds[0]), Some(1));
    let claimed = inbox
        .next_pending()
        .expect("next pending")
        .expect("pending notification");
    assert_eq!(claimed.notification_id(), notification_id);
    while read_wake_byte(fds[0]).is_some() {}
    inbox.acknowledge(&notification_id).expect("acknowledge");
    assert!(!store.has_pending_notifications_hint());
    assert!(read_wake_byte(fds[0]).is_none());
    store.clear_notification_wake_fd();
    unsafe {
        let _ = libc::close(fds[0]);
        let _ = libc::close(fds[1]);
    }
}
