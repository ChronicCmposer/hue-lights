use hue_scheduler::{
    CancelScheduledRequest, CancelScheduledResult, ControlError, CreateScheduledRequest,
    CreateScheduledResult, DriftTolerance, ListScheduledRequest, ListScheduledResult, OnDrift,
    ScheduledJobDetail, ScheduledJobSummary, ScheduledJobView,
    TargetKind as SchedulerTargetKind, TargetSpec, TargetWriteSpec, TriggerSelection, WriteSpec,
    parse_utc_timestamp,
};
use serde_json::{Map, Value, json};

use crate::arguments::{
    as_array, as_bool, as_f64, as_string, as_u16, as_u64, as_variant, nested_object, object,
    reject_unknown_fields, required_field,
};
use crate::backend::{HueBackend, TargetKind, TargetWrite};
use crate::mutation_tools::parse_target_writes_argument;
use crate::outcome::{ToolFailure, serialize_payload};
use crate::schema::{
    HUE_CANCEL_SCHEDULED_TOOL, HUE_LIST_SCHEDULED_TOOL, HUE_SET_AT_TOOL, ON_DRIFT_VARIANTS,
};

const TARGETS_ARGUMENT: &str = "targets";
const DURATION_ARGUMENT: &str = "duration";
const RUN_AT_ARGUMENT: &str = "run_at";
const DELAY_MS_ARGUMENT: &str = "delay_ms";
const AFTER_TRANSITION_OF_ARGUMENT: &str = "after_transition_of";
const AFTER_JOB_ARGUMENT: &str = "after_job";
const ON_DRIFT_ARGUMENT: &str = "on_drift";
const INCLUDE_OFF_ARGUMENT: &str = "include_off";
const DRIFT_TOLERANCE_ARGUMENT: &str = "drift_tolerance";
const REQUEST_ID_ARGUMENT: &str = "request_id";
const DETAIL_ARGUMENT: &str = "detail";
const JOB_ID_ARGUMENT: &str = "job_id";

const SET_AT_FIELDS: &[&str] = &[
    TARGETS_ARGUMENT,
    DURATION_ARGUMENT,
    RUN_AT_ARGUMENT,
    DELAY_MS_ARGUMENT,
    AFTER_TRANSITION_OF_ARGUMENT,
    AFTER_JOB_ARGUMENT,
    ON_DRIFT_ARGUMENT,
    INCLUDE_OFF_ARGUMENT,
    DRIFT_TOLERANCE_ARGUMENT,
    REQUEST_ID_ARGUMENT,
];

pub(crate) fn dispatch(
    backend: &dyn HueBackend,
    name: &str,
    arguments: &Value,
) -> Option<Result<Value, ToolFailure>> {
    match name {
        HUE_SET_AT_TOOL => Some(set_at(backend, arguments)),
        HUE_LIST_SCHEDULED_TOOL => Some(list_scheduled(backend, arguments)),
        HUE_CANCEL_SCHEDULED_TOOL => Some(cancel_scheduled(backend, arguments)),
        _ => None,
    }
}

fn control_failure(error: ControlError) -> ToolFailure {
    let category = error.kind();
    ToolFailure::categorized(category, error.to_string())
}

fn to_scheduler_kind(kind: TargetKind) -> SchedulerTargetKind {
    match kind {
        TargetKind::Light => SchedulerTargetKind::Light,
        TargetKind::Room => SchedulerTargetKind::Room,
        TargetKind::Zone => SchedulerTargetKind::Zone,
    }
}

fn scheduler_target_spec(write: &TargetWrite) -> Result<TargetSpec, ToolFailure> {
    let selector = write.selector();
    let kind = selector.kind().map(to_scheduler_kind);
    let spec = match (selector.id(), selector.name()) {
        (Some(id), None) => TargetSpec::from_id(id.as_str(), kind),
        (None, Some(name)) => TargetSpec::from_name(name, kind),
        _ => {
            return Err(ToolFailure::validation(
                "target selector must set exactly one of id or name",
            ));
        }
    };
    spec.map_err(|error| ToolFailure::validation(error.to_string()))
}

fn write_spec_from_writes(writes: &[TargetWrite]) -> Result<WriteSpec, ToolFailure> {
    let mut entries = Vec::with_capacity(writes.len());
    for write in writes {
        let target = scheduler_target_spec(write)?;
        let entry = TargetWriteSpec::new(target, write.state().clone())
            .map_err(|error| ToolFailure::validation(error.to_string()))?;
        entries.push(entry);
    }
    WriteSpec::new(entries).map_err(|error| ToolFailure::validation(error.to_string()))
}

fn parse_trigger(map: &Map<String, Value>) -> Result<TriggerSelection, ToolFailure> {
    let mut selection = TriggerSelection::new();
    if let Some(value) = map.get(RUN_AT_ARGUMENT) {
        let text = as_string(value, RUN_AT_ARGUMENT)?;
        let run_at_ms = parse_utc_timestamp(text)
            .map_err(|error| ToolFailure::validation(error.to_string()))?;
        selection = selection.run_at(run_at_ms);
    }
    if let Some(value) = map.get(DELAY_MS_ARGUMENT) {
        let delay_ms = as_u64(value, DELAY_MS_ARGUMENT)?;
        selection = selection.delay(delay_ms);
    }
    if let Some(value) = map.get(AFTER_TRANSITION_OF_ARGUMENT) {
        let items = as_array(value, AFTER_TRANSITION_OF_ARGUMENT)?;
        let mut lights = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let path = format!("{AFTER_TRANSITION_OF_ARGUMENT}.{index}");
            lights.push(as_string(item, &path)?.to_owned());
        }
        selection = selection.after_transition_of(lights);
    }
    if let Some(value) = map.get(AFTER_JOB_ARGUMENT) {
        let job_id = as_string(value, AFTER_JOB_ARGUMENT)?.to_owned();
        selection = selection.after_job(job_id);
    }
    if selection.count() != 1 {
        return Err(ToolFailure::validation(
            "must set exactly one of run_at, delay_ms, after_transition_of, or after_job",
        ));
    }
    Ok(selection)
}

fn parse_on_drift(map: &Map<String, Value>) -> Result<OnDrift, ToolFailure> {
    match map.get(ON_DRIFT_ARGUMENT) {
        None => Ok(OnDrift::Abort),
        Some(value) => as_variant(value, ON_DRIFT_ARGUMENT, ON_DRIFT_VARIANTS),
    }
}

fn parse_include_off(map: &Map<String, Value>) -> Result<bool, ToolFailure> {
    match map.get(INCLUDE_OFF_ARGUMENT) {
        None => Ok(false),
        Some(value) => as_bool(value, INCLUDE_OFF_ARGUMENT),
    }
}

fn parse_drift_tolerance(
    map: &Map<String, Value>,
) -> Result<Option<DriftTolerance>, ToolFailure> {
    let Some(value) = map.get(DRIFT_TOLERANCE_ARGUMENT) else {
        return Ok(None);
    };
    let object = nested_object(value, DRIFT_TOLERANCE_ARGUMENT)?;
    reject_unknown_fields(
        object,
        &["brightness", "mirek", "xy"],
        DRIFT_TOLERANCE_ARGUMENT,
    )?;
    let brightness = match object.get("brightness") {
        None => None,
        Some(item) => Some(as_f64(
            item,
            &format!("{DRIFT_TOLERANCE_ARGUMENT}.brightness"),
        )?),
    };
    let mirek = match object.get("mirek") {
        None => None,
        Some(item) => Some(as_u16(
            item,
            &format!("{DRIFT_TOLERANCE_ARGUMENT}.mirek"),
        )?),
    };
    let xy = match object.get("xy") {
        None => None,
        Some(item) => Some(as_f64(item, &format!("{DRIFT_TOLERANCE_ARGUMENT}.xy"))?),
    };
    DriftTolerance::new(brightness, mirek, xy)
        .map(Some)
        .map_err(|error| ToolFailure::validation(error.to_string()))
}

fn set_at(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, SET_AT_FIELDS, "")?;
    let request_id = as_string(
        required_field(map, REQUEST_ID_ARGUMENT, "")?,
        REQUEST_ID_ARGUMENT,
    )?
    .to_owned();
    let writes = parse_target_writes_argument(map)?;
    let write_spec = write_spec_from_writes(&writes)?;
    let trigger = parse_trigger(map)?;
    let on_drift = parse_on_drift(map)?;
    let include_off = parse_include_off(map)?;
    let drift_tolerance = parse_drift_tolerance(map)?;
    let mut request = CreateScheduledRequest::new(request_id.clone(), trigger, write_spec)
        .with_on_drift(on_drift)
        .with_include_off(include_off);
    if let Some(tolerance) = drift_tolerance {
        request = request.with_drift_tolerance(tolerance);
    }
    let result = backend
        .create_scheduled(&request)
        .map_err(|error| control_failure(error).with_request_id(Some(request_id)))?;
    create_payload(&result)
}

fn list_scheduled(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &[DETAIL_ARGUMENT], "")?;
    let detail = match map.get(DETAIL_ARGUMENT) {
        None => false,
        Some(value) => as_bool(value, DETAIL_ARGUMENT)?,
    };
    let request = ListScheduledRequest::new(detail);
    let result = backend
        .list_scheduled(&request)
        .map_err(control_failure)?;
    list_payload(&result)
}

fn cancel_scheduled(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &[JOB_ID_ARGUMENT], "")?;
    let job_id = as_string(
        required_field(map, JOB_ID_ARGUMENT, "")?,
        JOB_ID_ARGUMENT,
    )?
    .to_owned();
    let request = CancelScheduledRequest::new(job_id);
    let result = backend
        .cancel_scheduled(&request)
        .map_err(control_failure)?;
    cancel_payload(&result)
}

fn job_summary_map(summary: &ScheduledJobSummary) -> Result<Map<String, Value>, ToolFailure> {
    match serialize_payload(summary)? {
        Value::Object(map) => Ok(map),
        _ => Err(ToolFailure::internal("failed to encode tool result")),
    }
}

fn insert_if_some<T: serde::Serialize>(
    map: &mut Map<String, Value>,
    key: &str,
    value: Option<T>,
) -> Result<(), ToolFailure> {
    if let Some(value) = value {
        map.insert(key.to_owned(), serialize_payload(&value)?);
    }
    Ok(())
}

fn job_detail_map(detail: &ScheduledJobDetail) -> Result<Map<String, Value>, ToolFailure> {
    let mut map = job_summary_map(detail.summary())?;
    map.insert(
        "write_spec".to_owned(),
        serialize_payload(detail.write_spec())?,
    );
    map.insert(
        "pre_state".to_owned(),
        serialize_payload(detail.baseline().lights())?,
    );
    insert_if_some(
        &mut map,
        "drift_tolerance",
        detail.drift_tolerance().cloned(),
    )?;
    insert_if_some(
        &mut map,
        "anchor_expected_state",
        detail.anchor_expected_state().cloned(),
    )?;
    insert_if_some(
        &mut map,
        "anchor_expected_end_at",
        detail.anchor_expected_end_at().map(str::to_owned),
    )?;
    insert_if_some(
        &mut map,
        "terminal_result",
        detail.terminal_result().cloned(),
    )?;
    Ok(map)
}

fn job_view_json(view: &ScheduledJobView) -> Result<Value, ToolFailure> {
    match view {
        ScheduledJobView::Compact(summary) => Ok(Value::Object(job_summary_map(summary)?)),
        ScheduledJobView::Detail(detail) => Ok(Value::Object(job_detail_map(detail)?)),
    }
}

fn insert_bridge_time(
    map: &mut Map<String, Value>,
    time_ms: u64,
    time: &str,
    time_zone: &str,
) {
    map.insert("bridge_time_ms".to_owned(), json!(time_ms));
    map.insert("bridge_time".to_owned(), json!(time));
    map.insert("bridge_time_zone".to_owned(), json!(time_zone));
}

fn create_payload(result: &CreateScheduledResult) -> Result<Value, ToolFailure> {
    let mut map = job_detail_map(result.job())?;
    map.insert("created".to_owned(), json!(result.created()));
    insert_bridge_time(
        &mut map,
        result.bridge_time_ms(),
        result.bridge_time(),
        result.bridge_time_zone(),
    );
    Ok(Value::Object(map))
}

fn list_payload(result: &ListScheduledResult) -> Result<Value, ToolFailure> {
    let mut map = Map::new();
    map.insert("detail".to_owned(), json!(result.detail()));
    insert_bridge_time(
        &mut map,
        result.bridge_time_ms(),
        result.bridge_time(),
        result.bridge_time_zone(),
    );
    let jobs = result
        .jobs()
        .iter()
        .map(job_view_json)
        .collect::<Result<Vec<Value>, ToolFailure>>()?;
    map.insert("jobs".to_owned(), Value::Array(jobs));
    Ok(Value::Object(map))
}

fn cancel_payload(result: &CancelScheduledResult) -> Result<Value, ToolFailure> {
    let mut map = Map::new();
    map.insert("job_id".to_owned(), json!(result.job_id()));
    map.insert(
        "cancelled_job_ids".to_owned(),
        serialize_payload(&result.cancelled_job_ids())?,
    );
    map.insert(
        "cascade_cancelled_ids".to_owned(),
        serialize_payload(&result.cascade_cancelled_ids())?,
    );
    let cancelled_jobs = result
        .cancelled_jobs()
        .iter()
        .map(|job| {
            json!({
                "job_id": job.job_id(),
                "status": job.status().as_str(),
                "completed_at_ms": job.completed_at_ms(),
                "completed_at": job.completed_at(),
            })
        })
        .collect::<Vec<Value>>();
    map.insert("cancelled_jobs".to_owned(), Value::Array(cancelled_jobs));
    insert_bridge_time(
        &mut map,
        result.bridge_time_ms(),
        result.bridge_time(),
        result.bridge_time_zone(),
    );
    Ok(Value::Object(map))
}
