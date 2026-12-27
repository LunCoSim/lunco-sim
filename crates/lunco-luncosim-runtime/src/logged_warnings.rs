//! The `LoggedWarnings` query over the process's record of warnings and errors.

use bevy::prelude::*;
use lunco_api::queries::{
    ApiQueryError, ApiQueryProvider, ApiQueryRegistry, ApiQueryResult, api_param_u64,
};
use lunco_api_core::{ApiErrorCode, ApiQueryParameterSchema, ApiQuerySchema, ApiValue, api_value};
use lunco_luncosim_core::log_record::{LoggedLevel, logged_since};

/// Read the warnings and errors this process logged after a cursor.
///
/// The record is process-wide, so the simulation World's answer covers the
/// lines of the window World too.
struct LoggedWarningsProvider;

impl ApiQueryProvider for LoggedWarningsProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "LoggedWarnings"
    }

    fn schema(&self) -> ApiQuerySchema {
        ApiQuerySchema {
            name: self.name().to_owned(),
            description: Some(
                "Read the warnings and errors this process logged, in both Worlds.".to_owned(),
            ),
            parameters: Some(vec![ApiQueryParameterSchema {
                name: "after".to_owned(),
                type_name: "u64".to_owned(),
                required: false,
                description: "Cursor of an earlier answer; only later events are returned. Omitted or 0 reads from process start".to_owned(),
                allowed_values: None,
            }]),
            exactly_one_of: Vec::new(),
            response: Some(
                "Fields: cursor (pass it as `after` next time), warnings and errors (counts in entries), dropped (events after the cursor that are no longer kept), entries[]. Each entry has sequence, level (warning or error), target, message; oldest first. Repeats are separate entries."
                    .to_owned(),
            ),
        }
    }

    fn execute(&self, _world: &World, params: &ApiValue) -> ApiQueryResult {
        let after = match params.get("after") {
            None => 0,
            Some(_) => api_param_u64(params, "after").ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "LoggedWarnings `after` must be an unsigned integer",
                )
            })?,
        };
        let logged = logged_since(after);
        let count = |level: LoggedLevel| {
            logged
                .events
                .iter()
                .filter(|event| event.level == level)
                .count()
        };
        let (warnings, errors) = (count(LoggedLevel::Warning), count(LoggedLevel::Error));
        let entries = logged
            .events
            .iter()
            .map(|event| {
                api_value!({
                    "sequence": event.sequence,
                    "level": event.level.as_str(),
                    "target": event.target.clone(),
                    "message": event.message.clone(),
                })
            })
            .collect::<Vec<_>>();
        Ok(Some(api_value!({
            "cursor": logged.cursor,
            "warnings": warnings,
            "errors": errors,
            "dropped": logged.dropped,
            "entries": entries,
        })))
    }
}

pub(crate) fn register(app: &mut App) {
    app.init_resource::<ApiQueryRegistry>();
    app.world_mut()
        .resource_mut::<ApiQueryRegistry>()
        .register(LoggedWarningsProvider);
}
