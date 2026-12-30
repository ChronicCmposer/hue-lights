use std::collections::BTreeMap;
use hue_scheduler::{
    CancelScheduledRequest, CancelScheduledResult, ControlError, CreateScheduledRequest,
    CreateScheduledResult, ListScheduledRequest, ListScheduledResult,
};
use libhue::{
    BehaviorInstanceCreate, BehaviorInstanceResource, BehaviorInstanceUpdate,
    BehaviorScriptResource, BridgeResource, DiagnosticResourceType, ErrorCategory, EventResource,
    GroupKind, GroupMetadataInput, GroupUpdate, GroupView, GroupedLightState, HueError,
    LightResource, LightState, ResourceId, ResourceIdentifier, ResourceType, SceneCreate,
    SceneRecall, SceneResource, SmartSceneCreate, SmartSceneResource, SmartSceneUpdate,
};
use serde::{Serialize, Serializer};
use serde_json::Value;

pub type HueResult<T> = Result<T, HueError>;
pub type ResourceWriteResult = HueWriteResult<Value>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HueReadSource {
    Cache,
    Live,
}

impl HueReadSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cache => "cache",
            Self::Live => "live",
        }
    }
}

impl Serialize for HueReadSource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Freshness {
    source: HueReadSource,
    as_of: String,
    stale: bool,
}

impl Freshness {
    pub fn new(source: HueReadSource, as_of: impl Into<String>, stale: bool) -> Self {
        Self {
            source,
            as_of: as_of.into(),
            stale,
        }
    }

    pub fn source(&self) -> HueReadSource {
        self.source
    }

    pub fn as_of(&self) -> &str {
        &self.as_of
    }

    pub fn stale(&self) -> bool {
        self.stale
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TransitionTiming {
    duration_ms: u32,
    started_at: String,
    ends_at: String,
    remaining_ms: u64,
}

impl TransitionTiming {
    pub fn new(
        duration_ms: u32,
        started_at: impl Into<String>,
        ends_at: impl Into<String>,
        remaining_ms: u64,
    ) -> Self {
        Self {
            duration_ms,
            started_at: started_at.into(),
            ends_at: ends_at.into(),
            remaining_ms,
        }
    }

    pub fn duration_ms(&self) -> u32 {
        self.duration_ms
    }

    pub fn started_at(&self) -> &str {
        &self.started_at
    }

    pub fn ends_at(&self) -> &str {
        &self.ends_at
    }

    pub fn remaining_ms(&self) -> u64 {
        self.remaining_ms
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HueReadResult<T> {
    value: T,
    source: HueReadSource,
    as_of: String,
    freshness: BTreeMap<String, Freshness>,
    transitions: BTreeMap<String, TransitionTiming>,
}

impl<T> HueReadResult<T> {
    pub fn new(value: T, source: HueReadSource, as_of: impl Into<String>) -> Self {
        Self {
            value,
            source,
            as_of: as_of.into(),
            freshness: BTreeMap::new(),
            transitions: BTreeMap::new(),
        }
    }

    pub fn with_freshness(mut self, freshness: BTreeMap<String, Freshness>) -> Self {
        self.freshness = freshness;
        self
    }

    pub fn with_transitions(
        mut self,
        transitions: BTreeMap<String, TransitionTiming>,
    ) -> Self {
        self.transitions = transitions;
        self
    }

    pub fn freshness(&self) -> &BTreeMap<String, Freshness> {
        &self.freshness
    }

    pub fn transitions(&self) -> &BTreeMap<String, TransitionTiming> {
        &self.transitions
    }

    pub fn value(&self) -> &T {
        &self.value
    }

    pub fn into_value(self) -> T {
        self.value
    }

    pub fn source(&self) -> HueReadSource {
        self.source
    }

    pub fn as_of(&self) -> &str {
        &self.as_of
    }

    pub fn into_parts(
        self,
    ) -> (
        T,
        HueReadSource,
        String,
        BTreeMap<String, Freshness>,
        BTreeMap<String, TransitionTiming>,
    ) {
        (
            self.value,
            self.source,
            self.as_of,
            self.freshness,
            self.transitions,
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HueWriteResult<S> {
    resource_id: ResourceId,
    resource_type: ResourceType,
    state: S,
    verified: bool,
    observed: Value,
    diagnostics: Vec<String>,
    status: WriteStatus,
    reason: WriteReason,
    pre_state: Value,
    expected: Value,
    post_state: Value,
    changed_fields: Vec<String>,
    affected_light_ids: Vec<String>,
    skipped_light_ids: Vec<String>,
    written_at: Option<String>,
    verification_attempts: Vec<VerificationAttempt>,
    confirmed_at: Option<String>,
}

impl<S> HueWriteResult<S> {
    pub fn new(
        resource_id: ResourceId,
        resource_type: ResourceType,
        state: S,
        verified: bool,
        observed: Value,
        diagnostics: Vec<String>,
    ) -> Self {
        let status = if verified {
            WriteStatus::AppliedVerified
        } else {
            WriteStatus::AppliedUnverified
        };
        let reason = if verified {
            WriteReason::Confirmed
        } else {
            WriteReason::NoStateEcho
        };
        Self {
            resource_id,
            resource_type,
            state,
            verified,
            observed: observed.clone(),
            diagnostics,
            status,
            reason,
            pre_state: Value::Null,
            expected: Value::Null,
            post_state: observed,
            changed_fields: Vec::new(),
            affected_light_ids: Vec::new(),
            skipped_light_ids: Vec::new(),
            written_at: None,
            verification_attempts: Vec::new(),
            confirmed_at: None,
        }
    }

    pub fn with_status_reason(mut self, status: WriteStatus, reason: WriteReason) -> Self {
        self.status = status;
        self.reason = reason;
        self
    }

    pub fn with_verification(
        mut self,
        verification_attempts: Vec<VerificationAttempt>,
        confirmed_at: Option<String>,
    ) -> Self {
        self.verification_attempts = verification_attempts;
        self.confirmed_at = confirmed_at;
        self
    }

    pub fn with_states(
        mut self,
        pre_state: Value,
        expected: Value,
        post_state: Value,
        changed_fields: Vec<String>,
    ) -> Self {
        self.pre_state = pre_state;
        self.expected = expected;
        self.post_state = post_state;
        self.changed_fields = changed_fields;
        self
    }

    pub fn with_light_ids(
        mut self,
        affected_light_ids: Vec<String>,
        skipped_light_ids: Vec<String>,
    ) -> Self {
        self.affected_light_ids = affected_light_ids;
        self.skipped_light_ids = skipped_light_ids;
        self
    }

    pub fn with_written_at(mut self, written_at: impl Into<String>) -> Self {
        self.written_at = Some(written_at.into());
        self
    }

    pub fn resource_id(&self) -> &ResourceId {
        &self.resource_id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn state(&self) -> &S {
        &self.state
    }

    pub fn verified(&self) -> bool {
        self.verified
    }

    pub fn observed(&self) -> &Value {
        &self.observed
    }

    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    pub fn status(&self) -> WriteStatus {
        self.status
    }

    pub fn reason(&self) -> WriteReason {
        self.reason
    }

    pub fn pre_state(&self) -> &Value {
        &self.pre_state
    }

    pub fn expected(&self) -> &Value {
        &self.expected
    }

    pub fn post_state(&self) -> &Value {
        &self.post_state
    }

    pub fn changed_fields(&self) -> &[String] {
        &self.changed_fields
    }

    pub fn affected_light_ids(&self) -> &[String] {
        &self.affected_light_ids
    }

    pub fn skipped_light_ids(&self) -> &[String] {
        &self.skipped_light_ids
    }

    pub fn written_at(&self) -> Option<&str> {
        self.written_at.as_deref()
    }

    pub fn verification_attempts(&self) -> &[VerificationAttempt] {
        &self.verification_attempts
    }

    pub fn confirmed_at(&self) -> Option<&str> {
        self.confirmed_at.as_deref()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetKind {
    Light,
    Room,
    Zone,
}

impl TargetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Room => "room",
            Self::Zone => "zone",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetSelectorValue {
    Id(ResourceId),
    Name(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSelector {
    kind: Option<TargetKind>,
    value: TargetSelectorValue,
}

impl TargetSelector {
    pub fn from_id(id: ResourceId, kind: Option<TargetKind>) -> Self {
        Self {
            kind,
            value: TargetSelectorValue::Id(id),
        }
    }

    pub fn from_name(name: impl Into<String>, kind: Option<TargetKind>) -> Self {
        Self {
            kind,
            value: TargetSelectorValue::Name(name.into()),
        }
    }

    pub fn kind(&self) -> Option<TargetKind> {
        self.kind
    }

    pub fn id(&self) -> Option<&ResourceId> {
        match &self.value {
            TargetSelectorValue::Id(id) => Some(id),
            TargetSelectorValue::Name(_) => None,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match &self.value {
            TargetSelectorValue::Id(_) => None,
            TargetSelectorValue::Name(name) => Some(name),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TargetWrite {
    selector: TargetSelector,
    state: LightState,
}

impl TargetWrite {
    pub fn new(selector: TargetSelector, state: LightState) -> Self {
        Self { selector, state }
    }

    pub fn selector(&self) -> &TargetSelector {
        &self.selector
    }

    pub fn state(&self) -> &LightState {
        &self.state
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupSelector {
    kind: Option<GroupKind>,
    value: TargetSelectorValue,
}

impl GroupSelector {
    pub fn from_id(id: ResourceId, kind: Option<GroupKind>) -> Self {
        Self {
            kind,
            value: TargetSelectorValue::Id(id),
        }
    }

    pub fn from_name(name: impl Into<String>, kind: Option<GroupKind>) -> Self {
        Self {
            kind,
            value: TargetSelectorValue::Name(name.into()),
        }
    }

    pub fn kind(&self) -> Option<GroupKind> {
        self.kind
    }

    pub fn id(&self) -> Option<&ResourceId> {
        match &self.value {
            TargetSelectorValue::Id(id) => Some(id),
            TargetSelectorValue::Name(_) => None,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match &self.value {
            TargetSelectorValue::Id(_) => None,
            TargetSelectorValue::Name(name) => Some(name),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupMemberKind {
    Light,
    Device,
}

impl GroupMemberKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Device => "device",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMemberSelector {
    kind: GroupMemberKind,
    value: TargetSelectorValue,
}

impl GroupMemberSelector {
    pub fn from_id(id: ResourceId, kind: GroupMemberKind) -> Self {
        Self {
            kind,
            value: TargetSelectorValue::Id(id),
        }
    }

    pub fn from_name(name: impl Into<String>, kind: GroupMemberKind) -> Self {
        Self {
            kind,
            value: TargetSelectorValue::Name(name.into()),
        }
    }

    pub fn kind(&self) -> GroupMemberKind {
        self.kind
    }

    pub fn id(&self) -> Option<&ResourceId> {
        match &self.value {
            TargetSelectorValue::Id(id) => Some(id),
            TargetSelectorValue::Name(_) => None,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match &self.value {
            TargetSelectorValue::Id(_) => None,
            TargetSelectorValue::Name(name) => Some(name),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroupCreateRequest {
    kind: GroupKind,
    metadata: GroupMetadataInput,
    add: Vec<GroupMemberSelector>,
    allow_room_reassign: bool,
}

impl GroupCreateRequest {
    pub fn new(
        kind: GroupKind,
        metadata: GroupMetadataInput,
        add: Vec<GroupMemberSelector>,
        allow_room_reassign: bool,
    ) -> Self {
        Self {
            kind,
            metadata,
            add,
            allow_room_reassign,
        }
    }

    pub fn kind(&self) -> GroupKind {
        self.kind
    }

    pub fn metadata(&self) -> &GroupMetadataInput {
        &self.metadata
    }

    pub fn add(&self) -> &[GroupMemberSelector] {
        &self.add
    }

    pub fn allow_room_reassign(&self) -> bool {
        self.allow_room_reassign
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GroupWriteState {
    kind: GroupKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<GroupMetadataInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    children: Option<Vec<ResourceIdentifier>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detached_children: Option<Vec<ResourceIdentifier>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    grouped_light_id: Option<ResourceId>,
}

impl GroupWriteState {
    pub fn new(kind: GroupKind) -> Self {
        Self {
            kind,
            metadata: None,
            children: None,
            detached_children: None,
            grouped_light_id: None,
        }
    }

    pub fn with_metadata(mut self, metadata: GroupMetadataInput) -> Self {
        self.metadata = Some(metadata);
        self
    }

    pub fn with_children(mut self, children: Vec<ResourceIdentifier>) -> Self {
        self.children = Some(children);
        self
    }

    pub fn with_detached_children(mut self, children: Vec<ResourceIdentifier>) -> Self {
        self.detached_children = Some(children);
        self
    }

    pub fn with_grouped_light_id(mut self, grouped_light_id: ResourceId) -> Self {
        self.grouped_light_id = Some(grouped_light_id);
        self
    }

    pub fn kind(&self) -> GroupKind {
        self.kind
    }

    pub fn metadata(&self) -> Option<&GroupMetadataInput> {
        self.metadata.as_ref()
    }

    pub fn children(&self) -> Option<&[ResourceIdentifier]> {
        self.children.as_deref()
    }

    pub fn detached_children(&self) -> Option<&[ResourceIdentifier]> {
        self.detached_children.as_deref()
    }

    pub fn grouped_light_id(&self) -> Option<&ResourceId> {
        self.grouped_light_id.as_ref()
    }
}

pub type GroupWriteResult = HueWriteResult<GroupWriteState>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMembershipTarget {
    group: GroupSelector,
    add: Vec<GroupMemberSelector>,
    remove: Vec<GroupMemberSelector>,
    allow_empty: bool,
    allow_room_reassign: bool,
}

impl GroupMembershipTarget {
    pub fn new(
        group: GroupSelector,
        add: Vec<GroupMemberSelector>,
        remove: Vec<GroupMemberSelector>,
        allow_empty: bool,
        allow_room_reassign: bool,
    ) -> Self {
        Self {
            group,
            add,
            remove,
            allow_empty,
            allow_room_reassign,
        }
    }

    pub fn group(&self) -> &GroupSelector {
        &self.group
    }

    pub fn add(&self) -> &[GroupMemberSelector] {
        &self.add
    }

    pub fn remove(&self) -> &[GroupMemberSelector] {
        &self.remove
    }

    pub fn allow_empty(&self) -> bool {
        self.allow_empty
    }

    pub fn allow_room_reassign(&self) -> bool {
        self.allow_room_reassign
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GroupMembershipWriteState {
    kind: GroupKind,
    changed: bool,
    added_light_ids: Vec<ResourceId>,
    removed_light_ids: Vec<ResourceId>,
    affected_light_ids: Vec<ResourceId>,
    device_ids: Vec<ResourceId>,
    affected_scene_ids: Vec<ResourceId>,
    affected_smart_scene_ids: Vec<ResourceId>,
    affected_behavior_instance_ids: Vec<ResourceId>,
    prior_room_ids: Vec<ResourceId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    grouped_light_id: Option<ResourceId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    grouped_light_present: Option<bool>,
}

impl GroupMembershipWriteState {
    pub fn new(kind: GroupKind) -> Self {
        Self {
            kind,
            changed: false,
            added_light_ids: Vec::new(),
            removed_light_ids: Vec::new(),
            affected_light_ids: Vec::new(),
            device_ids: Vec::new(),
            affected_scene_ids: Vec::new(),
            affected_smart_scene_ids: Vec::new(),
            affected_behavior_instance_ids: Vec::new(),
            prior_room_ids: Vec::new(),
            grouped_light_id: None,
            grouped_light_present: None,
        }
    }

    pub fn with_changed(mut self, changed: bool) -> Self {
        self.changed = changed;
        self
    }

    pub fn with_light_ids(
        mut self,
        added_light_ids: Vec<ResourceId>,
        removed_light_ids: Vec<ResourceId>,
        affected_light_ids: Vec<ResourceId>,
    ) -> Self {
        self.added_light_ids = added_light_ids;
        self.removed_light_ids = removed_light_ids;
        self.affected_light_ids = affected_light_ids;
        self
    }

    pub fn with_device_ids(mut self, device_ids: Vec<ResourceId>) -> Self {
        self.device_ids = device_ids;
        self
    }

    pub fn with_affected_resources(
        mut self,
        affected_scene_ids: Vec<ResourceId>,
        affected_smart_scene_ids: Vec<ResourceId>,
        affected_behavior_instance_ids: Vec<ResourceId>,
    ) -> Self {
        self.affected_scene_ids = affected_scene_ids;
        self.affected_smart_scene_ids = affected_smart_scene_ids;
        self.affected_behavior_instance_ids = affected_behavior_instance_ids;
        self
    }

    pub fn with_prior_room_ids(mut self, prior_room_ids: Vec<ResourceId>) -> Self {
        self.prior_room_ids = prior_room_ids;
        self
    }

    pub fn with_grouped_light(
        mut self,
        grouped_light_id: Option<ResourceId>,
        present: bool,
    ) -> Self {
        self.grouped_light_id = grouped_light_id;
        self.grouped_light_present = Some(present);
        self
    }

    pub fn kind(&self) -> GroupKind {
        self.kind
    }

    pub fn changed(&self) -> bool {
        self.changed
    }

    pub fn added_light_ids(&self) -> &[ResourceId] {
        &self.added_light_ids
    }

    pub fn removed_light_ids(&self) -> &[ResourceId] {
        &self.removed_light_ids
    }

    pub fn affected_light_ids(&self) -> &[ResourceId] {
        &self.affected_light_ids
    }

    pub fn device_ids(&self) -> &[ResourceId] {
        &self.device_ids
    }

    pub fn affected_scene_ids(&self) -> &[ResourceId] {
        &self.affected_scene_ids
    }

    pub fn affected_smart_scene_ids(&self) -> &[ResourceId] {
        &self.affected_smart_scene_ids
    }

    pub fn affected_behavior_instance_ids(&self) -> &[ResourceId] {
        &self.affected_behavior_instance_ids
    }

    pub fn prior_room_ids(&self) -> &[ResourceId] {
        &self.prior_room_ids
    }

    pub fn grouped_light_id(&self) -> Option<&ResourceId> {
        self.grouped_light_id.as_ref()
    }

    pub fn grouped_light_present(&self) -> Option<bool> {
        self.grouped_light_present
    }
}

pub type GroupMembershipResult = HueWriteResult<GroupMembershipWriteState>;

pub fn group_delete_dependents_error(
    kind: GroupKind,
    id: &ResourceId,
    scene_ids: &[ResourceId],
    smart_scene_ids: &[ResourceId],
    behavior_instance_ids: &[ResourceId],
) -> HueError {
    fn format_ids(ids: &[ResourceId]) -> String {
        if ids.is_empty() {
            "none".to_owned()
        } else {
            ids.iter()
                .map(ResourceId::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        }
    }
    HueError::validation(format!(
        "cannot delete {} {} without force: referenced by {} scene(s) [{}], {} smart scene(s) [{}], and {} behavior instance(s) [{}]; set force true to delete anyway",
        kind.as_str(),
        id.as_str(),
        scene_ids.len(),
        format_ids(scene_ids),
        smart_scene_ids.len(),
        format_ids(smart_scene_ids),
        behavior_instance_ids.len(),
        format_ids(behavior_instance_ids),
    ))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BrightnessAdjustment {
    Factor(f64),
    Delta(f64),
}

pub const DEFAULT_VERIFY_POLL_MS: u64 = 500;
pub const DEFAULT_VERIFY_MAX_MS: u64 = 5000;
pub const MAX_VERIFY_POLL_MS: u64 = 60_000;
pub const MAX_VERIFY_MAX_MS: u64 = 86_400_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verification {
    enabled: bool,
    poll_ms: u64,
    max_ms: Option<u64>,
}

impl Verification {
    pub fn default_enabled() -> Self {
        Self {
            enabled: true,
            poll_ms: DEFAULT_VERIFY_POLL_MS,
            max_ms: None,
        }
    }

    pub fn disabled() -> Self {
        Self {
            enabled: false,
            poll_ms: DEFAULT_VERIFY_POLL_MS,
            max_ms: None,
        }
    }

    pub fn enabled_with(poll_ms: u64, max_ms: Option<u64>) -> Self {
        Self {
            enabled: true,
            poll_ms,
            max_ms,
        }
    }

    pub fn is_enabled(self) -> bool {
        self.enabled
    }

    pub fn poll_ms(self) -> u64 {
        self.poll_ms
    }

    pub fn max_ms(self, base_max_ms: u64) -> u64 {
        self.max_ms.unwrap_or(base_max_ms).min(MAX_VERIFY_MAX_MS)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VerificationAttempt {
    at_ms: u64,
    observed: Value,
}

impl VerificationAttempt {
    pub fn new(at_ms: u64, observed: Value) -> Self {
        Self { at_ms, observed }
    }

    pub fn at_ms(&self) -> u64 {
        self.at_ms
    }

    pub fn observed(&self) -> &Value {
        &self.observed
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteStatus {
    AppliedVerified,
    AppliedUnverified,
    Unchanged,
    Partial,
    Rejected,
    TransportError,
}

impl WriteStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AppliedVerified => "applied_verified",
            Self::AppliedUnverified => "applied_unverified",
            Self::Unchanged => "unchanged",
            Self::Partial => "partial",
            Self::Rejected => "rejected",
            Self::TransportError => "transport_error",
        }
    }

    pub fn is_failure(self) -> bool {
        matches!(self, Self::Partial | Self::Rejected | Self::TransportError)
    }

    pub fn failure_category(self) -> Option<&'static str> {
        match self {
            Self::Partial | Self::Rejected => Some("rejected"),
            Self::TransportError => Some("transport_error"),
            Self::AppliedVerified | Self::AppliedUnverified | Self::Unchanged => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteReason {
    Confirmed,
    NoStateEcho,
    NoChange,
    VerificationDisabled,
    HttpError,
    Rejected,
    TransportError,
}

impl WriteReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::NoStateEcho => "no_state_echo",
            Self::NoChange => "no_change",
            Self::VerificationDisabled => "verification_disabled",
            Self::HttpError => "http_error",
            Self::Rejected => "rejected",
            Self::TransportError => "transport_error",
        }
    }
}

pub fn error_write_status_reason(error: &HueError) -> (WriteStatus, WriteReason) {
    match error.category() {
        ErrorCategory::Http => (WriteStatus::Rejected, WriteReason::HttpError),
        ErrorCategory::Rejected => (WriteStatus::Rejected, WriteReason::Rejected),
        _ => (WriteStatus::TransportError, WriteReason::TransportError),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WritePath {
    GroupedLight,
    Lights,
}

impl WritePath {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GroupedLight => "grouped_light",
            Self::Lights => "lights",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TargetState {
    Light(LightState),
    Grouped(GroupedLightState),
}

impl Serialize for TargetState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Light(state) => state.serialize(serializer),
            Self::Grouped(state) => state.serialize(serializer),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TargetWriteResult {
    resource_id: ResourceId,
    resource_type: ResourceType,
    path: WritePath,
    state: TargetState,
    verified: bool,
    observed: Value,
    error: Option<HueError>,
    diagnostics: Vec<String>,
    skipped: bool,
    status: WriteStatus,
    reason: WriteReason,
    pre_state: Value,
    expected: Value,
    post_state: Value,
    changed_fields: Vec<String>,
    affected_light_ids: Vec<String>,
    skipped_light_ids: Vec<String>,
    written_at: Option<String>,
    verification_attempts: Vec<VerificationAttempt>,
    confirmed_at: Option<String>,
}

impl TargetWriteResult {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        resource_id: ResourceId,
        resource_type: ResourceType,
        path: WritePath,
        state: TargetState,
        verified: bool,
        observed: Value,
        error: Option<HueError>,
        diagnostics: Vec<String>,
    ) -> Self {
        let (status, reason) = if let Some(error) = &error {
            error_write_status_reason(error)
        } else if verified {
            (WriteStatus::AppliedVerified, WriteReason::Confirmed)
        } else {
            (WriteStatus::AppliedUnverified, WriteReason::NoStateEcho)
        };
        Self {
            resource_id,
            resource_type,
            path,
            state,
            verified,
            observed: observed.clone(),
            error,
            diagnostics,
            skipped: false,
            status,
            reason,
            pre_state: Value::Null,
            expected: Value::Null,
            post_state: observed,
            changed_fields: Vec::new(),
            affected_light_ids: Vec::new(),
            skipped_light_ids: Vec::new(),
            written_at: None,
            verification_attempts: Vec::new(),
            confirmed_at: None,
        }
    }

    pub fn with_skipped(mut self) -> Self {
        self.skipped = true;
        self
    }

    pub fn with_status_reason(mut self, status: WriteStatus, reason: WriteReason) -> Self {
        self.status = status;
        self.reason = reason;
        self
    }

    pub fn with_verification(
        mut self,
        verification_attempts: Vec<VerificationAttempt>,
        confirmed_at: Option<String>,
    ) -> Self {
        self.verification_attempts = verification_attempts;
        self.confirmed_at = confirmed_at;
        self
    }

    pub fn with_states(
        mut self,
        pre_state: Value,
        expected: Value,
        post_state: Value,
        changed_fields: Vec<String>,
    ) -> Self {
        self.pre_state = pre_state;
        self.expected = expected;
        self.post_state = post_state;
        self.changed_fields = changed_fields;
        self
    }

    pub fn with_light_ids(
        mut self,
        affected_light_ids: Vec<String>,
        skipped_light_ids: Vec<String>,
    ) -> Self {
        self.affected_light_ids = affected_light_ids;
        self.skipped_light_ids = skipped_light_ids;
        self
    }

    pub fn with_written_at(mut self, written_at: impl Into<String>) -> Self {
        self.written_at = Some(written_at.into());
        self
    }

    pub fn resource_id(&self) -> &ResourceId {
        &self.resource_id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn path(&self) -> WritePath {
        self.path
    }

    pub fn state(&self) -> &TargetState {
        &self.state
    }

    pub fn verified(&self) -> bool {
        self.verified
    }

    pub fn observed(&self) -> &Value {
        &self.observed
    }

    pub fn error(&self) -> Option<&HueError> {
        self.error.as_ref()
    }

    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    pub fn skipped(&self) -> bool {
        self.skipped
    }

    pub fn status(&self) -> WriteStatus {
        self.status
    }

    pub fn reason(&self) -> WriteReason {
        self.reason
    }

    pub fn pre_state(&self) -> &Value {
        &self.pre_state
    }

    pub fn expected(&self) -> &Value {
        &self.expected
    }

    pub fn post_state(&self) -> &Value {
        &self.post_state
    }

    pub fn changed_fields(&self) -> &[String] {
        &self.changed_fields
    }

    pub fn affected_light_ids(&self) -> &[String] {
        &self.affected_light_ids
    }

    pub fn skipped_light_ids(&self) -> &[String] {
        &self.skipped_light_ids
    }

    pub fn written_at(&self) -> Option<&str> {
        self.written_at.as_deref()
    }

    pub fn verification_attempts(&self) -> &[VerificationAttempt] {
        &self.verification_attempts
    }

    pub fn confirmed_at(&self) -> Option<&str> {
        self.confirmed_at.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneLightResult {
    resource_id: ResourceId,
    verified: bool,
    observed: Value,
    error: Option<HueError>,
    status: WriteStatus,
    reason: WriteReason,
}

impl SceneLightResult {
    pub fn new(
        resource_id: ResourceId,
        verified: bool,
        observed: Value,
        error: Option<HueError>,
    ) -> Self {
        let (status, reason) = if let Some(error) = &error {
            error_write_status_reason(error)
        } else if verified {
            (WriteStatus::AppliedVerified, WriteReason::Confirmed)
        } else {
            (WriteStatus::AppliedUnverified, WriteReason::NoStateEcho)
        };
        Self {
            resource_id,
            verified,
            observed,
            error,
            status,
            reason,
        }
    }

    pub fn with_status_reason(mut self, status: WriteStatus, reason: WriteReason) -> Self {
        self.status = status;
        self.reason = reason;
        self
    }

    pub fn resource_id(&self) -> &ResourceId {
        &self.resource_id
    }

    pub fn verified(&self) -> bool {
        self.verified
    }

    pub fn observed(&self) -> &Value {
        &self.observed
    }

    pub fn error(&self) -> Option<&HueError> {
        self.error.as_ref()
    }

    pub fn status(&self) -> WriteStatus {
        self.status
    }

    pub fn reason(&self) -> WriteReason {
        self.reason
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneRecallResult {
    resource_id: ResourceId,
    resource_type: ResourceType,
    recall: SceneRecall,
    verified: bool,
    lights: Vec<SceneLightResult>,
    diagnostics: Vec<String>,
}

impl SceneRecallResult {
    pub fn new(
        resource_id: ResourceId,
        resource_type: ResourceType,
        recall: SceneRecall,
        verified: bool,
        lights: Vec<SceneLightResult>,
        diagnostics: Vec<String>,
    ) -> Self {
        Self {
            resource_id,
            resource_type,
            recall,
            verified,
            lights,
            diagnostics,
        }
    }

    pub fn resource_id(&self) -> &ResourceId {
        &self.resource_id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn recall(&self) -> &SceneRecall {
        &self.recall
    }

    pub fn verified(&self) -> bool {
        self.verified
    }

    pub fn lights(&self) -> &[SceneLightResult] {
        &self.lights
    }

    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }
}

pub trait HueBackend: Send + Sync {
    fn bridge_info(&self) -> HueResult<HueReadResult<BridgeResource>>;

    fn bridge_info_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BridgeResource>> {
        let _ = (fresh, max_age_ms);
        self.bridge_info()
    }

    fn list_lights(&self) -> HueResult<HueReadResult<Vec<LightResource>>>;

    fn list_lights_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<LightResource>>> {
        let _ = (fresh, max_age_ms);
        self.list_lights()
    }

    fn get_light(&self, id: &ResourceId) -> HueResult<HueReadResult<LightResource>>;

    fn get_light_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<LightResource>> {
        let _ = (fresh, max_age_ms);
        self.get_light(id)
    }

    fn list_groups(&self) -> HueResult<HueReadResult<Vec<GroupView>>>;

    fn list_groups_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<GroupView>>> {
        let _ = (fresh, max_age_ms);
        self.list_groups()
    }

    fn get_group(&self, id: &ResourceId) -> HueResult<HueReadResult<GroupView>>;

    fn get_group_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<GroupView>> {
        let _ = (fresh, max_age_ms);
        self.get_group(id)
    }

    fn list_scenes(&self) -> HueResult<HueReadResult<Vec<SceneResource>>>;

    fn list_scenes_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<SceneResource>>> {
        let _ = (fresh, max_age_ms);
        self.list_scenes()
    }

    fn list_smart_scenes(&self) -> HueResult<HueReadResult<Vec<SmartSceneResource>>>;

    fn list_smart_scenes_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<SmartSceneResource>>> {
        let _ = (fresh, max_age_ms);
        self.list_smart_scenes()
    }

    fn get_smart_scene(&self, id: &ResourceId)
        -> HueResult<HueReadResult<SmartSceneResource>>;

    fn get_smart_scene_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<SmartSceneResource>> {
        let _ = (fresh, max_age_ms);
        self.get_smart_scene(id)
    }

    fn list_behavior_scripts(&self) -> HueResult<HueReadResult<Vec<BehaviorScriptResource>>>;

    fn list_behavior_scripts_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<BehaviorScriptResource>>> {
        let _ = (fresh, max_age_ms);
        self.list_behavior_scripts()
    }

    fn get_behavior_script(
        &self,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<BehaviorScriptResource>>;

    fn get_behavior_script_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BehaviorScriptResource>> {
        let _ = (fresh, max_age_ms);
        self.get_behavior_script(id)
    }

    fn list_behavior_instances(
        &self,
    ) -> HueResult<HueReadResult<Vec<BehaviorInstanceResource>>>;

    fn list_behavior_instances_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<BehaviorInstanceResource>>> {
        let _ = (fresh, max_age_ms);
        self.list_behavior_instances()
    }

    fn get_behavior_instance(
        &self,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<BehaviorInstanceResource>>;

    fn get_behavior_instance_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BehaviorInstanceResource>> {
        let _ = (fresh, max_age_ms);
        self.get_behavior_instance(id)
    }

    fn list_resources(
        &self,
        resource_type: DiagnosticResourceType,
    ) -> HueResult<HueReadResult<Vec<EventResource>>>;

    fn list_resources_fresh(
        &self,
        resource_type: DiagnosticResourceType,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<EventResource>>> {
        let _ = (fresh, max_age_ms);
        self.list_resources(resource_type)
    }

    fn get_resource(
        &self,
        resource_type: DiagnosticResourceType,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<EventResource>>;

    fn get_resource_fresh(
        &self,
        resource_type: DiagnosticResourceType,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<EventResource>> {
        let _ = (fresh, max_age_ms);
        self.get_resource(resource_type, id)
    }

    fn set_light(
        &self,
        id: &ResourceId,
        state: &LightState,
    ) -> HueResult<HueWriteResult<LightState>>;

    fn set_light_with_verification(
        &self,
        id: &ResourceId,
        state: &LightState,
        verification: Verification,
    ) -> HueResult<HueWriteResult<LightState>> {
        let _ = verification;
        self.set_light(id, state)
    }

    fn set_group(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
    ) -> HueResult<HueWriteResult<GroupedLightState>>;

    fn set_group_with_verification(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
        verification: Verification,
    ) -> HueResult<HueWriteResult<GroupedLightState>> {
        let _ = verification;
        self.set_group(grouped_light_id, state)
    }

    fn set_targets(&self, targets: &[TargetWrite]) -> HueResult<Vec<TargetWriteResult>>;

    fn set_targets_with_verification(
        &self,
        targets: &[TargetWrite],
        verification: Verification,
    ) -> HueResult<Vec<TargetWriteResult>> {
        let _ = verification;
        self.set_targets(targets)
    }

    fn adjust_brightness(
        &self,
        targets: &[TargetSelector],
        adjustment: BrightnessAdjustment,
        duration: u32,
        include_off: bool,
    ) -> HueResult<Vec<TargetWriteResult>>;

    fn adjust_brightness_with_verification(
        &self,
        targets: &[TargetSelector],
        adjustment: BrightnessAdjustment,
        duration: u32,
        include_off: bool,
        verification: Verification,
    ) -> HueResult<Vec<TargetWriteResult>> {
        let _ = verification;
        self.adjust_brightness(targets, adjustment, duration, include_off)
    }

    fn recall_scene(
        &self,
        scene_id: &ResourceId,
        recall: &SceneRecall,
    ) -> HueResult<SceneRecallResult>;

    fn create_smart_scene(&self, request: &SmartSceneCreate) -> HueResult<ResourceWriteResult>;

    fn create_smart_scene_with_verification(
        &self,
        request: &SmartSceneCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        let _ = verification;
        self.create_smart_scene(request)
    }

    fn update_smart_scene(
        &self,
        id: &ResourceId,
        request: &SmartSceneUpdate,
    ) -> HueResult<ResourceWriteResult>;

    fn update_smart_scene_with_verification(
        &self,
        id: &ResourceId,
        request: &SmartSceneUpdate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        let _ = verification;
        self.update_smart_scene(id, request)
    }

    fn delete_smart_scene(&self, id: &ResourceId) -> HueResult<ResourceWriteResult>;

    fn delete_smart_scene_with_verification(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        let _ = verification;
        self.delete_smart_scene(id)
    }

    fn create_behavior_instance(
        &self,
        request: &BehaviorInstanceCreate,
    ) -> HueResult<ResourceWriteResult>;

    fn create_behavior_instance_with_verification(
        &self,
        request: &BehaviorInstanceCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        let _ = verification;
        self.create_behavior_instance(request)
    }

    fn update_behavior_instance(
        &self,
        id: &ResourceId,
        request: &BehaviorInstanceUpdate,
    ) -> HueResult<ResourceWriteResult>;

    fn update_behavior_instance_with_verification(
        &self,
        id: &ResourceId,
        request: &BehaviorInstanceUpdate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        let _ = verification;
        self.update_behavior_instance(id, request)
    }

    fn delete_behavior_instance(&self, id: &ResourceId) -> HueResult<ResourceWriteResult>;

    fn delete_behavior_instance_with_verification(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        let _ = verification;
        self.delete_behavior_instance(id)
    }

    fn create_scene(&self, request: &SceneCreate) -> HueResult<ResourceWriteResult>;

    fn create_scene_with_verification(
        &self,
        request: &SceneCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        let _ = verification;
        self.create_scene(request)
    }

    fn delete_scene(&self, id: &ResourceId) -> HueResult<ResourceWriteResult>;

    fn delete_scene_with_verification(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        let _ = verification;
        self.delete_scene(id)
    }

    fn create_group(&self, request: &GroupCreateRequest) -> HueResult<GroupWriteResult>;

    fn create_group_with_verification(
        &self,
        request: &GroupCreateRequest,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        let _ = verification;
        self.create_group(request)
    }

    fn update_group(
        &self,
        selector: &GroupSelector,
        request: &GroupUpdate,
    ) -> HueResult<GroupWriteResult>;

    fn update_group_with_verification(
        &self,
        selector: &GroupSelector,
        request: &GroupUpdate,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        let _ = verification;
        self.update_group(selector, request)
    }

    fn delete_group(
        &self,
        selector: &GroupSelector,
        force: bool,
    ) -> HueResult<GroupWriteResult>;

    fn delete_group_with_verification(
        &self,
        selector: &GroupSelector,
        force: bool,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        let _ = verification;
        self.delete_group(selector, force)
    }

    fn set_group_members(
        &self,
        targets: &[GroupMembershipTarget],
    ) -> HueResult<Vec<GroupMembershipResult>> {
        let _ = targets;
        Err(HueError::validation(
            "group membership writes are not supported by this backend",
        ))
    }

    fn set_group_members_with_verification(
        &self,
        targets: &[GroupMembershipTarget],
        verification: Verification,
    ) -> HueResult<Vec<GroupMembershipResult>> {
        let _ = verification;
        self.set_group_members(targets)
    }

    fn create_scheduled(
        &self,
        request: &CreateScheduledRequest,
    ) -> Result<CreateScheduledResult, ControlError>;

    fn list_scheduled(
        &self,
        request: &ListScheduledRequest,
    ) -> Result<ListScheduledResult, ControlError>;

    fn cancel_scheduled(
        &self,
        request: &CancelScheduledRequest,
    ) -> Result<CancelScheduledResult, ControlError>;
}
