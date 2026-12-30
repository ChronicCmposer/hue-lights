use serde::Serialize;
use serde_json::{Map, Value};

use crate::client::HueClient;
use crate::error::{ErrorCategory, HueError};
use crate::groups::{GroupCreate, GroupUpdate};
use crate::models::{ResourceEnvelope, ResourceId, ResourceIdentifier, ResourceType};
use crate::resources::{GroupKind, decode_envelope, map_not_found};
use crate::scheduling::{
    BehaviorInstanceCreate, BehaviorInstanceUpdate, ConfigurationValidation, SceneCreate,
    SmartSceneCreate, SmartSceneUpdate, validate_behavior_configuration,
};
use crate::state::{GroupedLightState, LightState, SceneRecall};

#[derive(Debug, Clone, PartialEq)]
pub struct MutationResult<S> {
    resource_id: ResourceId,
    resource_type: ResourceType,
    state: S,
    diagnostics: Vec<String>,
}

impl<S> MutationResult<S> {
    pub fn new(resource_id: ResourceId, resource_type: ResourceType, state: S) -> Self {
        Self {
            resource_id,
            resource_type,
            state,
            diagnostics: Vec::new(),
        }
    }

    pub fn with_diagnostics(mut self, diagnostics: Vec<String>) -> Self {
        self.diagnostics = diagnostics;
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

    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    pub fn into_state(self) -> S {
        self.state
    }
}

#[derive(Serialize)]
struct SceneRecallBody<'a> {
    recall: &'a SceneRecall,
}

impl HueClient {
    pub async fn set_light(
        &self,
        id: &ResourceId,
        state: &LightState,
    ) -> Result<MutationResult<LightState>, HueError> {
        state.validate()?;
        let path = format!("/clip/v2/resource/light/{}", id.as_str());
        let what = format!("light {id}");
        send_mutation(self, &path, &what, id, "light", state).await?;
        Ok(MutationResult::new(
            id.clone(),
            ResourceType::Light,
            state.clone(),
        ))
    }

    pub async fn set_group(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
    ) -> Result<MutationResult<GroupedLightState>, HueError> {
        state.validate()?;
        let path = format!(
            "/clip/v2/resource/grouped_light/{}",
            grouped_light_id.as_str()
        );
        let what = format!("grouped light {grouped_light_id}");
        send_mutation(
            self,
            &path,
            &what,
            grouped_light_id,
            "grouped_light",
            state,
        )
        .await?;
        Ok(MutationResult::new(
            grouped_light_id.clone(),
            ResourceType::GroupedLight,
            state.clone(),
        ))
    }

    pub async fn recall_scene(
        &self,
        scene_id: &ResourceId,
        recall: &SceneRecall,
    ) -> Result<MutationResult<SceneRecall>, HueError> {
        recall.validate()?;
        let body = SceneRecallBody { recall };
        let path = format!("/clip/v2/resource/scene/{}", scene_id.as_str());
        let what = format!("scene {scene_id}");
        send_mutation(self, &path, &what, scene_id, "scene", &body).await?;
        Ok(MutationResult::new(
            scene_id.clone(),
            ResourceType::Scene,
            *recall,
        ))
    }

    pub async fn create_room(&self, request: &GroupCreate) -> Result<ResourceId, HueError> {
        create_group(self, GroupKind::Room, request).await
    }

    pub async fn update_room(
        &self,
        id: &ResourceId,
        request: &GroupUpdate,
    ) -> Result<(), HueError> {
        update_group(self, GroupKind::Room, id, request).await
    }

    pub async fn delete_room(&self, id: &ResourceId) -> Result<(), HueError> {
        delete_group(self, GroupKind::Room, id).await
    }

    pub async fn create_zone(&self, request: &GroupCreate) -> Result<ResourceId, HueError> {
        create_group(self, GroupKind::Zone, request).await
    }

    pub async fn update_zone(
        &self,
        id: &ResourceId,
        request: &GroupUpdate,
    ) -> Result<(), HueError> {
        update_group(self, GroupKind::Zone, id, request).await
    }

    pub async fn delete_zone(&self, id: &ResourceId) -> Result<(), HueError> {
        delete_group(self, GroupKind::Zone, id).await
    }

    pub async fn create_smart_scene(
        &self,
        request: &SmartSceneCreate,
    ) -> Result<ResourceId, HueError> {
        request.validate()?;
        send_create(
            self,
            "/clip/v2/resource/smart_scene",
            "smart scene create",
            "smart_scene",
            request,
        )
        .await
    }

    pub async fn update_smart_scene(
        &self,
        id: &ResourceId,
        request: &SmartSceneUpdate,
    ) -> Result<(), HueError> {
        request.validate()?;
        let path = format!("/clip/v2/resource/smart_scene/{}", id.as_str());
        let what = format!("smart scene {id}");
        send_mutation(self, &path, &what, id, "smart_scene", request).await
    }

    pub async fn delete_smart_scene(&self, id: &ResourceId) -> Result<(), HueError> {
        let path = format!("/clip/v2/resource/smart_scene/{}", id.as_str());
        let what = format!("smart scene {id}");
        send_delete(self, &path, &what, id, "smart_scene").await
    }

    pub async fn create_behavior_instance(
        &self,
        request: &BehaviorInstanceCreate,
    ) -> Result<ResourceId, HueError> {
        request.validate()?;
        self.validate_configuration_for_script(request.script_id(), request.configuration())
            .await?;
        send_create(
            self,
            "/clip/v2/resource/behavior_instance",
            "behavior instance create",
            "behavior_instance",
            request,
        )
        .await
    }

    pub async fn update_behavior_instance(
        &self,
        id: &ResourceId,
        request: &BehaviorInstanceUpdate,
    ) -> Result<(), HueError> {
        request.validate()?;
        if let Some(configuration) = request.configuration() {
            self.validate_configuration_for_instance(id, configuration)
                .await?;
        }
        let path = format!("/clip/v2/resource/behavior_instance/{}", id.as_str());
        let what = format!("behavior instance {id}");
        send_mutation(self, &path, &what, id, "behavior_instance", request).await
    }

    pub async fn delete_behavior_instance(&self, id: &ResourceId) -> Result<(), HueError> {
        let path = format!("/clip/v2/resource/behavior_instance/{}", id.as_str());
        let what = format!("behavior instance {id}");
        send_delete(self, &path, &what, id, "behavior_instance").await
    }

    pub async fn create_scene(&self, request: &SceneCreate) -> Result<ResourceId, HueError> {
        request.validate()?;
        send_create(
            self,
            "/clip/v2/resource/scene",
            "scene create",
            "scene",
            request,
        )
        .await
    }

    pub async fn delete_scene(&self, id: &ResourceId) -> Result<(), HueError> {
        let path = format!("/clip/v2/resource/scene/{}", id.as_str());
        let what = format!("scene {id}");
        send_delete(self, &path, &what, id, "scene").await
    }

    async fn validate_configuration_for_script(
        &self,
        script_id: &ResourceId,
        configuration: &Map<String, Value>,
    ) -> Result<(), HueError> {
        match self.get_behavior_script(script_id).await {
            Ok(script) => match script.configuration_schema() {
                Some(schema) => match validate_behavior_configuration(schema, configuration) {
                    ConfigurationValidation::Valid
                    | ConfigurationValidation::Unsupported(_) => Ok(()),
                    ConfigurationValidation::Invalid(errors) => {
                        Err(HueError::validation(self.redact(&format!(
                            "behavior configuration does not match script schema: {}",
                            errors.join("; ")
                        ))))
                    }
                },
                None => Ok(()),
            },
            Err(error) if error.category() == ErrorCategory::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn validate_configuration_for_instance(
        &self,
        id: &ResourceId,
        configuration: &Map<String, Value>,
    ) -> Result<(), HueError> {
        match self.get_behavior_instance(id).await {
            Ok(instance) => match instance.script_id().cloned() {
                Some(script_id) => {
                    self.validate_configuration_for_script(&script_id, configuration)
                        .await
                }
                None => Ok(()),
            },
            Err(error) if error.category() == ErrorCategory::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

async fn create_group(
    client: &HueClient,
    kind: GroupKind,
    request: &GroupCreate,
) -> Result<ResourceId, HueError> {
    request.validate(kind)?;
    let kind_name = kind.as_str();
    let what = format!("{kind_name} create");
    let path = format!("/clip/v2/resource/{kind_name}");
    send_create(client, &path, &what, kind_name, request).await
}

async fn update_group(
    client: &HueClient,
    kind: GroupKind,
    id: &ResourceId,
    request: &GroupUpdate,
) -> Result<(), HueError> {
    request.validate(kind)?;
    let kind_name = kind.as_str();
    let what = format!("{kind_name} {id}");
    let path = format!("/clip/v2/resource/{kind_name}/{}", id.as_str());
    send_mutation(client, &path, &what, id, kind_name, request).await
}

async fn delete_group(
    client: &HueClient,
    kind: GroupKind,
    id: &ResourceId,
) -> Result<(), HueError> {
    let kind_name = kind.as_str();
    let what = format!("{kind_name} {id}");
    let path = format!("/clip/v2/resource/{kind_name}/{}", id.as_str());
    send_delete(client, &path, &what, id, kind_name).await
}

fn encode_command_body<B: Serialize>(
    client: &HueClient,
    what: &str,
    body: &B,
) -> Result<String, HueError> {
    serde_json::to_string(body).map_err(|error| {
        HueError::validation(client.redact(&format!("failed to encode {what}: {error}")))
    })
}

fn confirm_command_response(
    client: &HueClient,
    body: &str,
    what: &str,
    target_id: Option<&ResourceId>,
    target_type: &str,
) -> Result<ResourceId, HueError> {
    let envelope: ResourceEnvelope<ResourceIdentifier> = decode_envelope(client, body, what)?;
    let diagnostics: Vec<String> = envelope
        .errors()
        .iter()
        .map(|error| client.redact(error.description()))
        .collect();
    if !diagnostics.is_empty() {
        return Err(HueError::rejected(
            client.redact(&format!(
                "{what} command was rejected by the bridge: {}",
                diagnostics.join("; ")
            )),
            diagnostics,
        ));
    }
    let confirmed = envelope.data().iter().find(|identifier| {
        identifier.rtype() == target_type
            && target_id
                .map(|id| identifier.rid() == id)
                .unwrap_or(true)
    });
    match confirmed {
        Some(identifier) => Ok(identifier.rid().clone()),
        None => Err(HueError::protocol(client.redact(&format!(
            "{what} command response did not confirm the target resource"
        )))),
    }
}

async fn send_mutation<B: Serialize>(
    client: &HueClient,
    path: &str,
    what: &str,
    target_id: &ResourceId,
    target_type: &str,
    body: &B,
) -> Result<(), HueError> {
    let what = client.redact(what);
    let encoded = encode_command_body(client, &what, body)?;
    let response = client
        .put(path, &encoded)
        .await
        .map_err(|error| map_not_found(error, &what))?;
    confirm_command_response(
        client,
        response.body(),
        &what,
        Some(target_id),
        target_type,
    )?;
    Ok(())
}

async fn send_create<B: Serialize>(
    client: &HueClient,
    path: &str,
    what: &str,
    target_type: &str,
    body: &B,
) -> Result<ResourceId, HueError> {
    let what = client.redact(what);
    let encoded = encode_command_body(client, &what, body)?;
    let response = client
        .post(path, &encoded)
        .await
        .map_err(|error| map_not_found(error, &what))?;
    confirm_command_response(client, response.body(), &what, None, target_type)
}

async fn send_delete(
    client: &HueClient,
    path: &str,
    what: &str,
    target_id: &ResourceId,
    target_type: &str,
) -> Result<(), HueError> {
    let what = client.redact(what);
    let response = client
        .delete(path)
        .await
        .map_err(|error| map_not_found(error, &what))?;
    confirm_command_response(
        client,
        response.body(),
        &what,
        Some(target_id),
        target_type,
    )?;
    Ok(())
}
