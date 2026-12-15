//! Recent Events for scripts and agents: `PostRecentEvent` adds an entry and
//! `ReadRecentEvents` reads the history the status bar shows.

use bevy::prelude::*;
use lunco_command_contracts::{Ack, Reject};
use lunco_core::{Command, on_command, register_commands};
use lunco_status_core::status_bus::{SCRIPT_SOURCE, StatusBus, StatusLevel};

pub(crate) fn install(app: &mut App) {
    register_all_commands(app);
    #[cfg(feature = "api")]
    {
        app.init_resource::<lunco_api::ApiQueryRegistry>();
        app.world_mut()
            .resource_mut::<lunco_api::ApiQueryRegistry>()
            .register(ReadRecentEvents);
    }
}

/// Add an entry to Recent Events under the `script` source, without an
/// on-screen notice. `level` is `info` (the default), `warn` or `error`.
#[Command(default, window)]
pub struct PostRecentEvent {
    /// The message text.
    pub text: String,
    /// `info`, `warn` or `error`; empty means `info`.
    pub level: String,
}

#[on_command(PostRecentEvent)]
fn on_post_recent_event(
    trigger: On<PostRecentEvent>,
    bus: Option<ResMut<StatusBus>>,
) -> Result<Ack, Reject> {
    let request = trigger.event();
    let level = match request.level.as_str() {
        "" | "info" => StatusLevel::Info,
        "warn" => StatusLevel::Warn,
        "error" => StatusLevel::Error,
        other => {
            return Err(Reject::InvalidOp(format!(
                "PostRecentEvent level `{other}` must be info, warn or error"
            )));
        }
    };
    let Some(mut bus) = bus else {
        return Err(Reject::InvalidOp(
            "PostRecentEvent: Recent Events is not installed".to_owned(),
        ));
    };
    bus.push(SCRIPT_SOURCE, level, request.text.clone());
    Ok(Ack::default())
}

register_commands!(on_post_recent_event);

#[cfg(feature = "api")]
use lunco_api_core::{ApiQueryParameterSchema, ApiQuerySchema, ApiValue, api_value};

#[cfg(feature = "api")]
struct ReadRecentEvents;

#[cfg(feature = "api")]
fn level_name(level: StatusLevel) -> &'static str {
    match level {
        StatusLevel::Info => "info",
        StatusLevel::Warn => "warn",
        StatusLevel::Error => "error",
        StatusLevel::Attention => "attention",
        StatusLevel::Progress => "progress",
    }
}

#[cfg(feature = "api")]
fn parameter(name: &str, type_name: &str, description: &str) -> ApiQueryParameterSchema {
    ApiQueryParameterSchema {
        name: name.to_owned(),
        type_name: type_name.to_owned(),
        required: false,
        description: description.to_owned(),
        allowed_values: None,
    }
}

#[cfg(feature = "api")]
impl lunco_api::ApiQueryProvider for ReadRecentEvents {
    fn name(&self) -> &'static str {
        "ReadRecentEvents"
    }

    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn schema(&self) -> ApiQuerySchema {
        ApiQuerySchema {
            name: self.name().to_owned(),
            description: Some(
                "Read the Recent Events history, oldest first. Each event has a sequence number that only grows, so pass the last one seen as `after` to read only newer events."
                    .to_owned(),
            ),
            parameters: Some(vec![
                parameter("source", "string", "Only events from this source, such as `runtime-ui`."),
                parameter("after", "u64", "Only events with a larger sequence number."),
            ]),
            exactly_one_of: Vec::new(),
            response: Some(
                "{ total: u64, events: [{ sequence: u64, source: string, level: string, message: string, age_s: f64 }] }. total is the sequence number of the newest event; the history keeps only the latest events."
                    .to_owned(),
            ),
        }
    }

    fn execute(&self, world: &World, params: &ApiValue) -> lunco_api::ApiQueryResult {
        let bus = world.get_resource::<StatusBus>().ok_or_else(|| {
            lunco_api::ApiQueryError::new(
                lunco_api_core::ApiErrorCode::InternalError,
                "ReadRecentEvents: the status bus is not installed",
            )
        })?;
        let invalid = |message: &str| {
            lunco_api::ApiQueryError::new(
                lunco_api_core::ApiErrorCode::DeserializationError,
                format!("ReadRecentEvents {message}"),
            )
        };
        let source = match params.get("source") {
            None => None,
            Some(_) => Some(
                lunco_api::api_param_str(params, "source")
                    .ok_or_else(|| invalid("`source` must be a string"))?,
            ),
        };
        let after = match params.get("after") {
            None => 0,
            Some(_) => lunco_api::api_param_u64(params, "after")
                .ok_or_else(|| invalid("`after` must be an unsigned integer"))?,
        };
        let total = bus.history_total();
        let first = total - bus.history().len() as u64 + 1;
        let events: Vec<_> = bus
            .history()
            .enumerate()
            .map(|(offset, event)| (first + offset as u64, event))
            .filter(|(sequence, event)| {
                *sequence > after && source.is_none_or(|source| event.source == source)
            })
            .map(|(sequence, event)| {
                api_value!({
                    "sequence": sequence,
                    "source": event.source,
                    "level": level_name(event.level),
                    "message": event.message.clone(),
                    "age_s": event.at.elapsed().as_secs_f64(),
                })
            })
            .collect();
        Ok(Some(api_value!({ "total": total, "events": events })))
    }
}
