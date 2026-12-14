//! Native HTTP requests from Twin scripts.
//!
//! `http_request(url)` sends a GET, `http_request(url, body)` a POST and
//! `http_request(method, url, body)` any method; each returns a handle that
//! `http_result` polls. Any `http` or `https` URL is allowed, chosen by the
//! script, query included. A string body is sent as text, any other value as
//! JSON, and unit sends no body. A bearer token never comes from the Twin: the
//! user's `http_credentials` settings section maps a host to the environment
//! variable that holds its token.
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, LazyLock, OnceLock},
    time::{Duration, Instant},
};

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
struct Request {
    twin: u64,
    started: Instant,
    reply: Arc<OnceLock<Reply>>,
}
#[derive(Resource, Default)]
struct Requests {
    next: i64,
    pending: HashMap<i64, Request>,
}

fn target() -> Result<u64, String> {
    bridge::ensure_script_effect_allowed()?;
    let ctx = bridge::execution_context();
    if ctx.clock == lunco_core::RuntimeClock::Simulation {
        return Err("HTTP requires a presentation or operator callback".into());
    }
    ctx.target_twin()
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "HTTP requires a Twin-scoped invocation".into())
}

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
        let mut requests = w.get_resource_or_init::<Requests>();
        requests.pending.retain(|_, r| {
            r.started.elapsed() < Duration::from_secs(120) || r.reply.get().is_none()
        });
        if requests.pending.len() >= 32 {
            return Err("Too many outstanding HTTP requests".into());
        }
        if requests
            .pending
            .values()
            .filter(|r| r.reply.get().is_none())
            .count()
            >= 4
        {
            return Err("HTTP workers are busy".into());
        }
        let reply = Arc::new(OnceLock::new());
        let worker = Arc::clone(&reply);
        std::thread::Builder::new()
            .name("lunco-http".into())
            .spawn(move || {
                let _ = worker.set(transfer(call));
            })
            .map_err(|_| "Could not start HTTP worker")?;
        requests.next += 1;
        let id = requests.next;
        requests.pending.insert(
            id,
            Request {
                twin,
                started: Instant::now(),
                reply,
            },
        );
        Ok(id)
    })
    .ok_or("No active scripting world")?
    .map_err(Into::into)
}

fn poll(id: i64) -> Result<Dynamic, Box<EvalAltResult>> {
    let twin = target()?;
    bridge::with_world(|w| -> Result<Dynamic, String> {
        let mut requests = w
            .get_resource_mut::<Requests>()
            .ok_or("Unknown HTTP request")?;
        let request = requests
            .pending
            .get(&id)
            .filter(|r| r.twin == twin)
            .ok_or("Unknown or expired HTTP request")?;
        let Some(reply) = request.reply.get() else {
            return Ok(Dynamic::UNIT);
        };
        let mut result = Map::new();
        match reply {
            Ok(r) => {
                result.insert("ok".into(), (200..300).contains(&r.status).into());
                result.insert("status".into(), i64::from(r.status).into());
                result.insert("text".into(), r.text.clone().into());
                result.insert("error".into(), Dynamic::UNIT);
            }
            Err(e) => {
                result.insert("ok".into(), false.into());
                result.insert("status".into(), Dynamic::UNIT);
                result.insert("text".into(), Dynamic::UNIT);
                result.insert("error".into(), e.clone().into());
            }
        }
        requests.pending.remove(&id);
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
