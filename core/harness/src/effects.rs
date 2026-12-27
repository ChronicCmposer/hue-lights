use serde::ser::{Serialize, Serializer};
use serde_json::json;

use crate::state::{ResourceKey, resource_key_label};
use crate::store::Store;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    LoadSeed { generation: u64 },
    FetchResource { key: ResourceKey },
}

impl Serialize for Effect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = match self {
            Self::LoadSeed { generation } => json!({
                "type": "load_seed",
                "generation": generation,
            }),
            Self::FetchResource { key } => json!({
                "type": "fetch_resource",
                "key": resource_key_label(key),
            }),
        };
        value.serialize(serializer)
    }
}

pub trait StoreEffects: Send + Sync {
    fn load_seed(&self, store: &Store, generation: u64);

    fn fetch_resource(&self, store: &Store, key: ResourceKey);
}
