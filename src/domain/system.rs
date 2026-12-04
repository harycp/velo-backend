//! Pure domain models for system status & health telemetry.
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
