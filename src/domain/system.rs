//! Pure domain models for system status, health, and readiness telemetry.
//! Zero imports from HTTP frameworks or database drivers.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemHealthReport {
    pub service: String,
    pub environment: String,
    pub version: String,
    pub timezone: String,
    pub server_date_wib: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DependencyHealthStatus {
    Up,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemReadinessReport {
    pub ready: bool,
    pub postgres: DependencyHealthStatus,
    pub redis: DependencyHealthStatus,
}
