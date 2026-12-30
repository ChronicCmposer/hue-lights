use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::HueError;
use crate::models::{ResourceId, ResourceIdentifier};
use crate::resources::GroupKind;
use crate::scheduling::validate_resource_name;

const MAX_GROUP_APPDATA_LEN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomArchetype {
    LivingRoom,
    Kitchen,
    Dining,
    Bedroom,
    KidsBedroom,
    Bathroom,
    Nursery,
    Recreation,
    Office,
    Gym,
    Hallway,
    Toilet,
    FrontDoor,
    Garage,
    Terrace,
    Garden,
    Driveway,
    Carport,
    Home,
    Downstairs,
    Upstairs,
    TopFloor,
    Attic,
    GuestRoom,
    Staircase,
    Lounge,
    ManCave,
    Computer,
    Studio,
    Music,
    Tv,
    Reading,
    Closet,
    Storage,
    LaundryRoom,
    Balcony,
    Porch,
    Barbecue,
    Pool,
    Other,
}

impl RoomArchetype {
    pub const ALL: [Self; 40] = [
        Self::LivingRoom,
        Self::Kitchen,
        Self::Dining,
        Self::Bedroom,
        Self::KidsBedroom,
        Self::Bathroom,
        Self::Nursery,
        Self::Recreation,
        Self::Office,
        Self::Gym,
        Self::Hallway,
        Self::Toilet,
        Self::FrontDoor,
        Self::Garage,
        Self::Terrace,
        Self::Garden,
        Self::Driveway,
        Self::Carport,
        Self::Home,
        Self::Downstairs,
        Self::Upstairs,
        Self::TopFloor,
        Self::Attic,
        Self::GuestRoom,
        Self::Staircase,
        Self::Lounge,
        Self::ManCave,
        Self::Computer,
        Self::Studio,
        Self::Music,
        Self::Tv,
        Self::Reading,
        Self::Closet,
        Self::Storage,
        Self::LaundryRoom,
        Self::Balcony,
        Self::Porch,
        Self::Barbecue,
        Self::Pool,
        Self::Other,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LivingRoom => "living_room",
            Self::Kitchen => "kitchen",
            Self::Dining => "dining",
            Self::Bedroom => "bedroom",
            Self::KidsBedroom => "kids_bedroom",
            Self::Bathroom => "bathroom",
            Self::Nursery => "nursery",
            Self::Recreation => "recreation",
            Self::Office => "office",
            Self::Gym => "gym",
            Self::Hallway => "hallway",
            Self::Toilet => "toilet",
            Self::FrontDoor => "front_door",
            Self::Garage => "garage",
            Self::Terrace => "terrace",
            Self::Garden => "garden",
            Self::Driveway => "driveway",
            Self::Carport => "carport",
            Self::Home => "home",
            Self::Downstairs => "downstairs",
            Self::Upstairs => "upstairs",
            Self::TopFloor => "top_floor",
            Self::Attic => "attic",
            Self::GuestRoom => "guest_room",
            Self::Staircase => "staircase",
            Self::Lounge => "lounge",
            Self::ManCave => "man_cave",
            Self::Computer => "computer",
            Self::Studio => "studio",
            Self::Music => "music",
            Self::Tv => "tv",
            Self::Reading => "reading",
            Self::Closet => "closet",
            Self::Storage => "storage",
            Self::LaundryRoom => "laundry_room",
            Self::Balcony => "balcony",
            Self::Porch => "porch",
            Self::Barbecue => "barbecue",
            Self::Pool => "pool",
            Self::Other => "other",
        }
    }

    pub fn parse(value: &str) -> Result<Self, HueError> {
        Self::ALL
            .iter()
            .copied()
            .find(|archetype| archetype.as_str() == value)
            .ok_or_else(|| {
                HueError::validation("metadata.archetype must be a supported CLIP room archetype")
            })
    }
}

impl fmt::Display for RoomArchetype {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupMetadataInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archetype: Option<RoomArchetype>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    appdata: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image: Option<ResourceIdentifier>,
}

impl GroupMetadataInput {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            archetype: None,
            appdata: None,
            image: None,
        }
    }

    pub fn with_archetype(mut self, archetype: RoomArchetype) -> Self {
        self.archetype = Some(archetype);
        self
    }

    pub fn with_appdata(mut self, appdata: impl Into<String>) -> Self {
        self.appdata = Some(appdata.into());
        self
    }

    pub fn with_image(mut self, image: ResourceIdentifier) -> Self {
        self.image = Some(image);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.archetype.is_none()
            && self.appdata.is_none()
            && self.image.is_none()
    }

    pub fn validate(&self) -> Result<(), HueError> {
        if let Some(name) = self.name.as_deref() {
            validate_resource_name(Some(name))?;
        }
        if let Some(appdata) = self.appdata.as_deref() {
            if appdata.trim().is_empty() || appdata.chars().count() > MAX_GROUP_APPDATA_LEN {
                return Err(HueError::validation(format!(
                    "metadata.appdata must be between 1 and {MAX_GROUP_APPDATA_LEN} characters"
                )));
            }
        }
        Ok(())
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn archetype(&self) -> Option<RoomArchetype> {
        self.archetype
    }

    pub fn appdata(&self) -> Option<&str> {
        self.appdata.as_deref()
    }

    pub fn image(&self) -> Option<&ResourceIdentifier> {
        self.image.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupCreate {
    metadata: GroupMetadataInput,
    #[serde(default)]
    children: Vec<ResourceIdentifier>,
}

impl GroupCreate {
    pub fn new(metadata: GroupMetadataInput, children: Vec<ResourceIdentifier>) -> Self {
        Self { metadata, children }
    }

    pub fn validate(&self, kind: GroupKind) -> Result<(), HueError> {
        self.metadata.validate()?;
        validate_resource_name(self.metadata.name.as_deref())?;
        if self.metadata.archetype.is_none() {
            return Err(HueError::validation(
                "metadata.archetype is required when creating a group",
            ));
        }
        validate_children(kind, &self.children)
    }

    pub fn metadata(&self) -> &GroupMetadataInput {
        &self.metadata
    }

    pub fn children(&self) -> &[ResourceIdentifier] {
        &self.children
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metadata: Option<GroupMetadataInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    children: Option<Vec<ResourceIdentifier>>,
}

impl GroupUpdate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_metadata(mut self, metadata: GroupMetadataInput) -> Self {
        self.metadata = Some(metadata);
        self
    }

    pub fn with_children(mut self, children: Vec<ResourceIdentifier>) -> Self {
        self.children = Some(children);
        self
    }

    pub fn validate(&self, kind: GroupKind) -> Result<(), HueError> {
        if let Some(metadata) = &self.metadata {
            if metadata.is_empty() {
                return Err(HueError::validation(
                    "group update metadata must set at least one field",
                ));
            }
            metadata.validate()?;
        }
        if self.metadata.is_none() && self.children.is_none() {
            return Err(HueError::validation(
                "group update must set at least one field",
            ));
        }
        if let Some(children) = &self.children {
            validate_children(kind, children)?;
        }
        Ok(())
    }

    pub fn metadata(&self) -> Option<&GroupMetadataInput> {
        self.metadata.as_ref()
    }

    pub fn children(&self) -> Option<&[ResourceIdentifier]> {
        self.children.as_deref()
    }
}

fn validate_children(kind: GroupKind, children: &[ResourceIdentifier]) -> Result<(), HueError> {
    let expected_rtype = match kind {
        GroupKind::Room => "device",
        GroupKind::Zone => "light",
    };
    let mut seen: BTreeSet<&ResourceId> = BTreeSet::new();
    for child in children {
        if child.rtype() != expected_rtype {
            return Err(HueError::validation(format!(
                "{} children must reference {expected_rtype} resources",
                kind.as_str()
            )));
        }
        if !seen.insert(child.rid()) {
            return Err(HueError::validation(format!(
                "{} children must not contain duplicate resources",
                kind.as_str()
            )));
        }
    }
    Ok(())
}
