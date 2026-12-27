use serde::Serialize;

use crate::client::HueClient;
use crate::error::HueError;
use crate::models::{ResourceEnvelope, ResourceId, ResourceIdentifier, ResourceType};
use crate::resources::{decode_envelope, map_not_found};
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
        let diagnostics = send_mutation(self, &path, &what, id, "light", state).await?;
        Ok(MutationResult {
            resource_id: id.clone(),
            resource_type: ResourceType::Light,
            state: state.clone(),
            diagnostics,
        })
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
        let diagnostics = send_mutation(
            self,
            &path,
            &what,
            grouped_light_id,
            "grouped_light",
            state,
        )
        .await?;
        Ok(MutationResult {
            resource_id: grouped_light_id.clone(),
            resource_type: ResourceType::GroupedLight,
            state: state.clone(),
            diagnostics,
        })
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
        let diagnostics = send_mutation(self, &path, &what, scene_id, "scene", &body).await?;
        Ok(MutationResult {
            resource_id: scene_id.clone(),
            resource_type: ResourceType::Scene,
            state: *recall,
            diagnostics,
        })
    }
}

async fn send_mutation<B: Serialize>(
    client: &HueClient,
    path: &str,
    what: &str,
    target_id: &ResourceId,
    target_type: &str,
    body: &B,
) -> Result<Vec<String>, HueError> {
    let what = client.redact(what);
    let encoded = serde_json::to_string(body).map_err(|error| {
        HueError::validation(client.redact(&format!("failed to encode {what}: {error}")))
    })?;
    let response = client
        .put(path, &encoded)
        .await
        .map_err(|error| map_not_found(error, &what))?;
    let envelope: ResourceEnvelope<ResourceIdentifier> =
        decode_envelope(client, response.body(), &what)?;
    let diagnostics: Vec<String> = envelope
        .errors()
        .iter()
        .map(|error| client.redact(error.description()))
        .collect();
    if diagnostics.is_empty() {
        let confirmed = envelope
            .data()
            .iter()
            .any(|identifier| identifier.rid() == target_id && identifier.rtype() == target_type);
        if !confirmed {
            return Err(HueError::protocol(client.redact(&format!(
                "{what} command response did not confirm the target resource"
            ))));
        }
    }
    Ok(diagnostics)
}
