use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use hue_mcp::events::{
    EventRecord, EventSubscription, EventsHub, MAX_EVENT_DATA_BYTES, MAX_EVENT_DESCRIPTION_BYTES,
    MAX_EVENT_METADATA_BYTES, MAX_EVENT_TEXT_BYTES, parse_events_stream_params,
};
use hue_mcp::{NotificationSource, Notifier};
use hue_scheduler::{
    SCHEDULER_SCHEMA_VERSION, SchedulerData, SchedulerStore, format_utc_ms,
};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";
static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "hue-mcp-notifier-test-{label}-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("temp dir");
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

fn store_for(temp: &TempDir) -> SchedulerStore {
    SchedulerStore::new(temp.path().join("scheduler.json"))
}

fn notification(
    id: &str,
    session_id: Option<&str>,
    text: &str,
    created_at_ms: u64,
    delivered: bool,
) -> Value {
    let mut metadata = Map::new();
    metadata.insert("job_id".to_owned(), json!("job-1"));
    if let Some(session_id) = session_id {
        metadata.insert("origin_session_id".to_owned(), json!(session_id));
    }
    let mut value = json!({
        "notification_id": id,
        "job_id": "job-1",
        "status": "fired",
        "created_at_ms": created_at_ms,
        "text": text,
        "metadata": Value::Object(metadata),
    });
    if delivered {
        value["delivered_at_ms"] = json!(created_at_ms);
    }
    value
}

fn save_notifications(store: &SchedulerStore, notifications: Vec<Value>) {
    let data: SchedulerData = serde_json::from_value(json!({
        "schema_version": SCHEDULER_SCHEMA_VERSION,
        "next_job_sequence": 1,
        "jobs": [],
        "notifications": notifications,
    }))
    .expect("scheduler data");
    store.save(&data).expect("save scheduler store");
}

fn subscribe(
    hub: &EventsHub,
    session_id: &str,
    cursor: Option<&str>,
) -> (EventSubscription, mpsc::Receiver<EventRecord>) {
    let mut params = json!({
        "name": "hue.scheduled_job.finished",
        "arguments": {"session_id": session_id},
    });
    if let Some(cursor) = cursor {
        params["cursor"] = json!(cursor);
    }
    let request = parse_events_stream_params(Some(&params)).expect("stream request");
    let mut subscription = hub
        .subscribe(request, format!("key-{session_id}"))
        .expect("subscribe");
    let receiver = subscription.take_receiver().expect("receiver");
    (subscription, receiver)
}

fn wait_delivered(store: &SchedulerStore, ids: &[&str]) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let data = store.load().expect("load scheduler store");
        let all = ids.iter().all(|id| {
            data.notifications()
                .iter()
                .find(|notification| notification.notification_id() == *id)
                .is_some_and(|notification| notification.is_delivered())
        });
        if all {
            return;
        }
        assert!(Instant::now() < deadline, "notifications not delivered: {ids:?}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn try_event(receiver: &mut mpsc::Receiver<EventRecord>, timeout: Duration) -> EventRecord {
    let deadline = Instant::now() + timeout;
    loop {
        match receiver.try_recv() {
            Ok(record) => return record,
            Err(mpsc::error::TryRecvError::Empty) => {
                assert!(Instant::now() < deadline, "event did not arrive");
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("event receive failed: {error}"),
        }
    }
}

#[test]
fn notifier_routes_only_to_matching_session_streams_and_acknowledges_no_origin() {
    let temp = TempDir::new("routing");
    let store = store_for(&temp);
    let hub = EventsHub::new();
    let (_subscription_a, mut receiver_a) = subscribe(&hub, "session-a", None);
    let (_subscription_b, mut receiver_b) = subscribe(&hub, "session-b", None);
    let source = NotificationSource::new(store.clone(), vec![APP_KEY.to_owned()]);
    let notifier = Notifier::start(source, hub.clone()).expect("start notifier");
    let mut malformed = notification("notification-job-bad", None, "malformed", 40, false);
    malformed["metadata"]["origin_session_id"] = json!(42);
    save_notifications(
        &store,
        vec![
            notification("notification-job-a", Some("session-a"), "job a finished", 10, false),
            notification("notification-job-b", Some("session-b"), "job b finished", 20, false),
            notification("notification-job-none", None, "no origin", 30, false),
            malformed,
        ],
    );
    wait_delivered(
        &store,
        &[
            "notification-job-a",
            "notification-job-b",
            "notification-job-none",
            "notification-job-bad",
        ],
    );
    let event_a = try_event(&mut receiver_a, Duration::from_secs(1));
    assert_eq!(event_a.event_id(), "notification-job-a");
    assert_eq!(event_a.session_id(), "session-a");
    assert_eq!(event_a.data()["session_id"], json!("session-a"));
    let event_b = try_event(&mut receiver_b, Duration::from_secs(1));
    assert_eq!(event_b.event_id(), "notification-job-b");
    assert_eq!(event_b.session_id(), "session-b");
    assert_eq!(event_b.data()["session_id"], json!("session-b"));
    assert!(receiver_a.try_recv().is_err());
    assert!(receiver_b.try_recv().is_err());
    drop(notifier);
}

#[test]
fn notifier_redacts_text_and_bounds_event_frame() {
    let temp = TempDir::new("redaction");
    let store = store_for(&temp);
    let text = format!("{APP_KEY}\n{}", "x".repeat(15_000));
    let mut item = notification("notification-job-redact", Some("session-a"), &text, 1_800_000_000_000, false);
    item["metadata"]["detail"] = json!(APP_KEY);
    item["metadata"]["padding"] = json!("y".repeat(15_000));
    save_notifications(&store, vec![item]);
    let source = NotificationSource::new(store, vec![APP_KEY.to_owned()]);
    let plan = source
        .replay_plan("session-a", None)
        .expect("replay plan");
    assert_eq!(plan.records().len(), 1);
    let record = &plan.records()[0];
    assert_eq!(record.event_id(), "notification-job-redact");
    assert_eq!(record.cursor(), "notification-job-redact");
    assert_eq!(record.session_id(), "session-a");
    assert_eq!(record.timestamp(), format_utc_ms(1_800_000_000_000));
    assert_eq!(plan.pending_ids(), ["notification-job-redact".to_owned()]);
    let data = record.data();
    let object = data.as_object().expect("event data object");
    for key in [
        "session_id",
        "description",
        "id",
        "source",
        "kind",
        "text",
        "metadata",
    ] {
        assert!(object.contains_key(key), "missing {key}");
    }
    assert_eq!(object.len(), 7);
    assert_eq!(object["id"], json!("notification-job-redact"));
    assert_eq!(object["source"], json!("hue-scheduler"));
    assert_eq!(object["kind"], json!("scheduled_job_terminal"));
    assert_eq!(object["session_id"], json!("session-a"));
    let event_text = object["text"].as_str().expect("text");
    let description = object["description"].as_str().expect("description");
    assert!(event_text.contains("[REDACTED]"));
    assert!(!event_text.contains(APP_KEY));
    assert!(!event_text.chars().any(char::is_control));
    assert!(event_text.len() <= MAX_EVENT_TEXT_BYTES);
    assert!(description.len() <= MAX_EVENT_DESCRIPTION_BYTES);
    assert!(!description.contains(APP_KEY));
    let metadata = object["metadata"].as_object().expect("metadata");
    let metadata_json = serde_json::to_string(metadata).expect("metadata json");
    assert!(metadata_json.len() <= MAX_EVENT_METADATA_BYTES);
    assert!(!metadata_json.contains(APP_KEY));
    let data_json = serde_json::to_string(&data).expect("data json");
    assert!(data_json.len() <= MAX_EVENT_DATA_BYTES);
}

#[test]
fn replay_plan_uses_notification_ids_replays_from_cursor_and_marks_pruned_cursor() {
    let temp = TempDir::new("replay");
    let store = store_for(&temp);
    save_notifications(
        &store,
        vec![
            notification("notification-job-n1", Some("session-a"), "first", 100, true),
            notification("notification-job-n2", Some("session-a"), "second", 200, false),
            notification("notification-job-n3", Some("session-b"), "other", 300, true),
        ],
    );
    let source = NotificationSource::new(store, vec![APP_KEY.to_owned()]);
    let all = source.replay_plan("session-a", None).expect("all plan");
    assert!(!all.truncated());
    assert_eq!(
        all.records()
            .iter()
            .map(|record| (record.event_id(), record.cursor()))
            .collect::<Vec<_>>(),
        vec![
            ("notification-job-n1", "notification-job-n1"),
            ("notification-job-n2", "notification-job-n2"),
        ]
    );
    assert_eq!(all.cursor(), Some("notification-job-n2"));
    assert_eq!(all.pending_ids(), ["notification-job-n2".to_owned()]);
    let from_cursor = source
        .replay_plan("session-a", Some("notification-job-n1"))
        .expect("cursor plan");
    assert!(!from_cursor.truncated());
    assert_eq!(from_cursor.records().len(), 1);
    assert_eq!(from_cursor.records()[0].event_id(), "notification-job-n2");
    assert_eq!(from_cursor.cursor(), Some("notification-job-n2"));
    assert_eq!(from_cursor.pending_ids(), ["notification-job-n2".to_owned()]);
    let pruned = source
        .replay_plan("session-a", Some("notification-job-pruned"))
        .expect("pruned plan");
    assert!(pruned.truncated());
    assert_eq!(pruned.records().len(), 2);
    assert_eq!(pruned.cursor(), Some("notification-job-n2"));
    let duplicate = source.replay_plan("session-a", None).expect("duplicate plan");
    assert_eq!(
        duplicate
            .records()
            .iter()
            .map(|record| record.event_id().to_owned())
            .collect::<Vec<_>>(),
        all.records()
            .iter()
            .map(|record| record.event_id().to_owned())
            .collect::<Vec<_>>()
    );
}

#[test]
fn notifier_wakes_on_store_write_and_shuts_down_promptly() {
    let temp = TempDir::new("wake");
    let store = store_for(&temp);
    let hub = EventsHub::new();
    let (_subscription, mut receiver) = subscribe(&hub, "session-a", None);
    let source = NotificationSource::new(store.clone(), vec![APP_KEY.to_owned()]);
    let mut notifier = Notifier::start_with_poll(source, hub.clone(), Duration::from_secs(30))
        .expect("start notifier");
    save_notifications(
        &store,
        vec![notification(
            "notification-job-wake",
            Some("session-a"),
            "wake",
            500,
            false,
        )],
    );
    let record = try_event(&mut receiver, Duration::from_secs(2));
    assert_eq!(record.event_id(), "notification-job-wake");
    wait_delivered(&store, &["notification-job-wake"]);
    let started = Instant::now();
    notifier.shutdown().expect("shutdown notifier");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn notifier_handles_scheduler_store_concurrent_reads() {
    let temp = TempDir::new("concurrent");
    let store = store_for(&temp);
    let notifications: Vec<Value> = (0..10)
        .map(|index| {
            notification(
                &format!("notification-job-{index}"),
                None,
                "no origin",
                100 + index,
                false,
            )
        })
        .collect();
    save_notifications(&store, notifications);
    let hub = EventsHub::new();
    let source = NotificationSource::new(store.clone(), vec![APP_KEY.to_owned()]);
    let notifier = Notifier::start_with_poll(source, hub, Duration::from_millis(20))
        .expect("start notifier");
    let mut readers = Vec::new();
    for _ in 0..4 {
        let reader_store = store.clone();
        readers.push(thread::spawn(move || {
            for _ in 0..100 {
                let data = reader_store.load().expect("concurrent load");
                assert_eq!(data.notifications().len(), 10);
            }
        }));
    }
    for reader in readers {
        reader.join().expect("reader thread");
    }
    let ids: Vec<String> = (0..10)
        .map(|index| format!("notification-job-{index}"))
        .collect();
    let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    wait_delivered(&store, &id_refs);
    let data = store.load().expect("load final");
    assert_eq!(data.notifications().len(), 10);
    assert!(data.notifications().iter().all(|notification| notification.is_delivered()));
    drop(notifier);
}
