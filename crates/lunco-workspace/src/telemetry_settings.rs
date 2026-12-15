//! Project and Twin scopes for the telemetry channel limit.
//!
//! The application-wide value is `telemetry.max_channels` in the user settings
//! file, owned by `lunco-telemetry`. A project may override it in
//! `.lunco/settings.json` and a Twin in its manifest `[settings]`; the Twin
//! value wins over the project value.

use bevy::prelude::*;
use lunco_settings::SettingsSection;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Twin manifest key for the telemetry channel limit.
pub const TELEMETRY_MAX_CHANNELS_KEY: &str = "telemetry.max_channels";
lunco_twin::declare_twin_setting! {
    key: TELEMETRY_MAX_CHANNELS_KEY,
    kind: Integer,
    owner: "lunco-workspace",
    description: "Maximum number of live telemetry channels for this Twin (a positive integer).",
}
pub(crate) const TELEMETRY_SECTION: &str = "telemetry";
pub(crate) const MAX_CHANNELS_FIELD: &str = "max_channels";

/// Project-local telemetry overrides. `None` inherits the application value.
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectTelemetrySettings {
    /// Override the live telemetry channel limit for this project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_channels: Option<usize>,
}

impl SettingsSection for ProjectTelemetrySettings {
    const KEY: &'static str = TELEMETRY_SECTION;

    fn validate_section(&self) -> Result<(), String> {
        validate_channel_limit(self.max_channels)
    }
}

/// A scoped channel limit must admit at least one channel.
pub fn validate_channel_limit(value: Option<usize>) -> Result<(), String> {
    match value {
        Some(0) => Err(format!(
            "{TELEMETRY_MAX_CHANNELS_KEY} must be a positive integer"
        )),
        _ => Ok(()),
    }
}

/// Read the Twin's optional channel limit without coercion.
pub fn twin_telemetry_max_channels(
    manifest: Option<&lunco_twin::TwinManifest>,
) -> Result<Option<usize>, String> {
    match manifest.and_then(|manifest| manifest.setting(TELEMETRY_MAX_CHANNELS_KEY)) {
        None => Ok(None),
        Some(lunco_twin::TwinSettingValue::Integer(value)) if *value > 0 => usize::try_from(*value)
            .map(Some)
            .map_err(|_| format!("{TELEMETRY_MAX_CHANNELS_KEY} is out of range")),
        Some(_) => Err(format!(
            "{TELEMETRY_MAX_CHANNELS_KEY} must be a positive integer"
        )),
    }
}

/// Read the project-local telemetry override. I/O belongs on the open worker.
pub fn read_project_telemetry_settings(root: &Path) -> Result<ProjectTelemetrySettings, String> {
    lunco_settings::read_optional_section::<ProjectTelemetrySettings>(
        &crate::scene_settings::project_settings_path(root),
    )
    .map(|settings| settings.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_channel_limit_round_trips_and_rejects_zero() {
        let dir = tempfile::tempdir().unwrap();
        let path = crate::scene_settings::project_settings_path(dir.path());
        assert_eq!(
            read_project_telemetry_settings(dir.path())
                .unwrap()
                .max_channels,
            None
        );
        lunco_storage::write_file_sync(&path, br#"{"telemetry":{"max_channels":9000}}"#).unwrap();
        assert_eq!(
            read_project_telemetry_settings(dir.path())
                .unwrap()
                .max_channels,
            Some(9000)
        );
        lunco_storage::write_file_sync(&path, br#"{"telemetry":{"max_channels":0}}"#).unwrap();
        assert!(read_project_telemetry_settings(dir.path()).is_err());
        lunco_storage::write_file_sync(&path, br#"{"telemetry":{"max_channels":"many"}}"#).unwrap();
        assert!(read_project_telemetry_settings(dir.path()).is_err());
    }
}
