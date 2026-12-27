//! Native HTTP requests from Twin scripts.
//!
//! `http_request(url)` sends a GET, `http_request(url, body)` a POST and
//! `http_request(method, url, body)` any method; each returns a handle that
//! `http_result` polls. Any `http` or `https` URL is allowed, chosen by the
//! script, query included. A string body is sent as text, any other value as
//! JSON, and unit sends no body. A bearer token never comes from the Twin: the
//! user's `http_credentials` settings section maps a host to the environment
//! variable that holds its token.
use std::{collections::BTreeMap, sync::LazyLock, time::Duration};

use bevy::prelude::{App, Resource};
use lunco_scripting_bridge_core as bridge;
use lunco_settings::{AppSettingsExt, SettingsSection};
use lunco_workspace::{TwinId, WorkspaceResource};
use rhai::{Dynamic, Engine, EvalAltResult, ImmutableString, Map};
use serde::{Deserialize, Serialize};

/// Largest request body a script may send.
const REQUEST_LIMIT: u64 = 60 * 1024;
/// Largest response a script may receive.
const RESPONSE_LIMIT: u64 = 1024 * 1024;
#[cfg(not(target_arch = "wasm32"))]
static CLIENT: LazyLock<lunco_assets_transport::HttpClient> =
    LazyLock::new(|| lunco_assets_transport::HttpClient::new(Duration::from_secs(20), 0));

/// The user's HTTP credentials: for each host, the name of the environment
/// variable holding its bearer token. Kept in user settings so a Twin can name
/// a host but never carry or choose an account key.
#[derive(Resource, Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default, deny_unknown_fields)]
pub struct HttpCredentials {
    /// Host name to environment variable name.
    pub bearer_env: BTreeMap<String, String>,
}

impl SettingsSection for HttpCredentials {
    const KEY: &'static str = "http_credentials";

    fn validate_section(&self) -> Result<(), String> {
        for (host, variable) in &self.bearer_env {
            if !lunco_twin::NetworkManifest::is_host_name(host) {
                return Err(format!("`{host}` is not a host name"));
            }
            if variable.is_empty() || variable.contains('=') {
                return Err(format!("`{variable}` is not an environment variable name"));
            }
        }
        Ok(())
    }
}

/// Install the credentials settings section once at runtime composition.
pub fn install(app: &mut App) {
    app.register_settings_section::<HttpCredentials>();
}

struct Call {
    method: String,
    url: String,
    /// Content type and text of the request body.
    body: Option<(&'static str, String)>,
    token: Option<String>,
}

struct Response {
    status: u16,
    text: String,
}
type Reply = Result<Response, String>;
const LIMITS: crate::worker_jobs::JobLimits = crate::worker_jobs::JobLimits {
    noun: "HTTP request",
    thread: "lunco-http",
    outstanding: 32,
    workers: 4,
};

fn target() -> Result<u64, String> {
    crate::worker_jobs::calling_twin("HTTP")
}

#[cfg(not(target_arch = "wasm32"))]
fn transfer(call: Call) -> Reply {
    use lunco_assets_transport::HttpError;
    let mut headers = vec![("Accept".to_owned(), "application/json".to_owned())];
    if let Some(token) = call.token {
        headers.push(("Authorization".into(), format!("Bearer {token}")));
    }
    if let Some((content_type, _)) = &call.body {
        headers.push(("Content-Type".into(), (*content_type).into()));
    }
    let response = CLIENT
        .request(
            &call.method,
            &call.url,
            &headers,
            call.body.as_ref().map(|(_, body)| body.as_bytes()),
            RESPONSE_LIMIT,
        )
        .map_err(|error| match error {
            HttpError::Timeout => "HTTP request timed out",
            HttpError::HostNotFound => "HTTP host could not be resolved",
            HttpError::Connection => "HTTP connection failed",
            HttpError::Tls => "HTTPS certificate or TLS negotiation failed",
            HttpError::Body => "Response exceeded 1 MiB or could not be read",
            _ => "HTTP transport failed",
        })?;
    Ok(Response {
        status: response.status,
        text: String::from_utf8(response.body).map_err(|_| "Expected a UTF-8 response")?,
    })
}

/// Unreachable in practice: `worker_jobs::start` refuses the work first.
#[cfg(target_arch = "wasm32")]
fn transfer(_call: Call) -> Reply {
    Err("HTTP requests from scripts need the desktop app".into())
}

fn get(url: ImmutableString) -> Result<i64, Box<EvalAltResult>> {
    start("GET".into(), url, Dynamic::UNIT)
}

fn post(url: ImmutableString, data: Dynamic) -> Result<i64, Box<EvalAltResult>> {
    let method = if data.is_unit() { "GET" } else { "POST" };
    start(method.into(), url, data)
}

/// The request body: unit sends none, a string is sent as text and any other
/// value as JSON.
fn body(data: Dynamic) -> Result<Option<(&'static str, String)>, Box<EvalAltResult>> {
    let body = if data.is_unit() {
        return Ok(None);
    } else if data.is_string() {
        ("text/plain; charset=utf-8", data.into_string()?)
    } else {
        let json = rhai::serde::from_dynamic::<serde_json::Value>(&data)?.to_string();
        ("application/json", json)
    };
    if body.1.len() as u64 > REQUEST_LIMIT {
        return Err("HTTP request exceeds 60 KiB".into());
    }
    Ok(Some(body))
}

fn start(
    method: ImmutableString,
    url: ImmutableString,
    data: Dynamic,
) -> Result<i64, Box<EvalAltResult>> {
    let twin = target()?;
    if method.is_empty() || !method.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return Err(
            format!("`{method}` is not an HTTP method (use upper case, such as GET)").into(),
        );
    }
    let parsed = url::Url::parse(&url).map_err(|error| format!("`{url}` is not a URL: {error}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("only http and https URLs are allowed, not `{url}`").into());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| format!("`{url}` has no host"))?
        .to_owned();
    let body = body(data)?;
    bridge::with_world(|w| -> Result<i64, String> {
        let ws = w
            .get_resource::<WorkspaceResource>()
            .ok_or("No active workspace")?;
        ws.0.twin(TwinId::new(twin)).ok_or("HTTP Twin is closed")?;
        let token = match w
            .get_resource::<HttpCredentials>()
            .and_then(|credentials| credentials.bearer_env.get(&host))
        {
            Some(variable) => Some(std::env::var(variable).map_err(|_| {
                format!("HTTP credential for `{host}` is unavailable: set the environment variable `{variable}`")
            })?),
            None => None,
        };
        let call = Call {
            method: method.to_string(),
            url: url.to_string(),
            body,
            token,
        };
        crate::worker_jobs::start(w, twin, &LIMITS, move || transfer(call))
    })
    .ok_or("No active scripting world")?
    .map_err(Into::into)
}

fn poll(id: i64) -> Result<Dynamic, Box<EvalAltResult>> {
    let twin = target()?;
    bridge::with_world(|w| -> Result<Dynamic, String> {
        let Some(reply) = crate::worker_jobs::take::<Reply>(w, twin, id, &LIMITS)? else {
            return Ok(Dynamic::UNIT);
        };
        let mut result = Map::new();
        match reply {
            Ok(r) => {
                result.insert("ok".into(), (200..300).contains(&r.status).into());
                result.insert("status".into(), i64::from(r.status).into());
                result.insert("text".into(), r.text.into());
                result.insert("error".into(), Dynamic::UNIT);
            }
            Err(e) => {
                result.insert("ok".into(), false.into());
                result.insert("status".into(), Dynamic::UNIT);
                result.insert("text".into(), Dynamic::UNIT);
                result.insert("error".into(), e.into());
            }
        }
        Ok(result.into())
    })
    .ok_or("No active scripting world")?
    .map_err(Into::into)
}

pub(super) fn register(engine: &mut Engine) {
    engine.register_fn("http_request", get);
    engine.register_fn("http_request", post);
    engine.register_fn("http_request", start);
    engine.register_fn("http_result", poll);
}
