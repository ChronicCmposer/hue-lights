pub mod client;
pub mod endpoint;
pub mod error;
pub mod events;
pub mod groups;
pub mod mdns;
pub mod models;
pub mod mutations;
pub mod resources;
pub mod scheduling;
pub mod ssdp;
pub mod state;
pub mod tls;
pub mod trust;

pub use client::{HttpTimeouts, HueClient, HueClientOptions, HueResponse, RetryPolicy};
pub use endpoint::{BRIDGE_HOST_ENV, BridgeEndpoint, BridgeHost, resolve_bridge_override};
pub use error::{ErrorCategory, FingerprintError, HueError};
pub use groups::{GroupCreate, GroupMetadataInput, GroupUpdate, RoomArchetype};
pub use events::{
    EVENTSTREAM_PATH, EventBatch, EventMessage, EventOperation, EventResource, EventStream,
    MAX_SSE_DATA_BYTES, MAX_SSE_LINE_BYTES,
};
pub use models::{
    AlertFeature, BridgeResource, BridgeTimeZone, ColorGamut, ColorState,
    ColorTemperatureDeltaFeature, ColorTemperatureState, ContentAssociationConfiguration,
    ContentConfiguration, ContentOrderConfiguration, ContentOrientationConfiguration,
    DimmingDeltaFeature, DimmingState, EffectsFeature, EffectsV2Action, EffectsV2Feature,
    EffectsV2Parameters, EffectsV2Status, GradientFeature, GradientFeaturePoint,
    GroupedLightResource, IdentifyFeature, LightDynamics, LightResource, MAX_RESOURCE_ID_LEN,
    MirekSchema, OnState, PowerUpColorState, PowerUpDimmingState, PowerUpFeature, PowerUpOnState,
    ProductData, ResourceEnvelope, ResourceError, ResourceId, ResourceIdentifier,
    ResourceMetadata, ResourceType, RoomResource, SceneAction, SceneActionState, SceneResource,
    SceneStatus, SignalingFeature, SignalingFeatureStatus, TimedEffectsFeature, XyColor,
    ZigbeeDeviceDiscoveryAction, ZigbeeDeviceDiscoveryResource, ZoneResource,
};
pub use mutations::MutationResult;
pub use resources::{DiagnosticResourceType, GroupKind, GroupView, build_group_views};
pub use scheduling::{
    BehaviorInstanceCreate, BehaviorInstanceDependee, BehaviorInstanceMetadata,
    BehaviorInstanceResource, BehaviorInstanceUpdate, BehaviorScriptMetadata,
    BehaviorScriptResource,
    ConfigurationValidation, MAX_CONFIGURATION_ERRORS, MAX_CONFIGURATION_SCHEMA_DEPTH,
    MAX_CONFIGURATION_SCHEMA_NODES, MAX_CONFIGURATION_VALIDATION_STEPS, MAX_RESOURCE_NAME_LEN,
    ResourceMetadataInput, SceneActionInput, SceneActionStateInput, SceneCreate, SmartSceneActiveTimeslot,
    SmartSceneCreate, SmartSceneDayTimeslots, SmartSceneRecall, SmartSceneRecallAction,
    SmartSceneResource, SmartSceneStartTime, SmartSceneStartTimeKind, SmartSceneState,
    SmartSceneTimeslot, SmartSceneUpdate, TimeOfDay, Weekday, validate_behavior_configuration,
};
pub use state::{
    GroupedLightState, LightState, MAX_TRANSITION_DURATION_MS, SceneRecall,
};
pub use mdns::{
    DEFAULT_MDNS_TIMEOUT, HUE_SERVICE_TYPE, build_mdns_advertisement, discover_bridge_mdns,
    discover_bridge_mdns_with_timeout, select_mdns_bridge,
};
pub use mdns::discover_bridge_mdns as discover_bridge;
pub use mdns::discover_bridge_mdns_with_timeout as discover_bridge_with_timeout;
pub use ssdp::{
    BridgeAdvertisement, DEFAULT_SSDP_TIMEOUT, MAX_SSDP_DATAGRAM_BYTES, SSDP_M_SEARCH_REQUEST,
    discover_bridge_at, parse_ssdp_response, select_bridge,
};
pub use tls::bridge_tls_config;
pub use trust::{
    APPLICATION_KEY_ENV, ApplicationKey, BRIDGE_CERT_SHA256_ENV, BridgeFingerprint,
    BridgeTrustConfig,
};
