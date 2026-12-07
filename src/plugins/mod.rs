#[cfg(feature = "plugin-hellworld")]
pub mod hellworld;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub optional: bool,
    pub enabled: bool,
    pub connected: bool,
    pub provider_count: usize,
    pub synced_plans: usize,
}
