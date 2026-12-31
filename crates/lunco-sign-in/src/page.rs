//! The page on which the user's own browser wallet signs.
//!
//! This computer serves it to this computer. Its address has a random key, so
//! no other page can guess it; requests must name this server as their host and
//! origin, so no other page can send them.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use crossbeam_channel::{Receiver, Sender, bounded};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};

const PAGE: &str = include_str!("page.html");
/// How long the page waits for the user.
const OPEN_FOR: Duration = Duration::from_secs(600);
/// How long the page waits for the host.
const HOST_ANSWERS: Duration = Duration::from_secs(30);

/// What the page asks of the application.
pub(crate) enum Asked {
    /// The wallet has this address: which text shall it sign?
    Address { address: String, answer: Answer },
    /// The wallet signed: is it accepted?
    Signature { signature: String, answer: Answer },
}

type Outcome = Result<String, String>;

/// Where the page waits for one outcome.
pub(crate) struct Answer(Option<oneshot::Sender<Outcome>>);

impl Answer {
    pub(crate) fn send(&mut self, outcome: Outcome) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(outcome); // the page may be gone
        }
    }
}

pub(crate) struct Page {
    url: String,
    asked: Receiver<Asked>,
    close: mpsc::UnboundedSender<Duration>,
    closed: Arc<AtomicBool>,
}

struct Server {
    /// `127.0.0.1:port`
    host: String,
    key: String,
    asked: Sender<Asked>,
}

impl Page {
    /// Serve the page on a free port. Dropping it ends the server.
    pub(crate) fn open() -> Result<Self, String> {
        let text = |error: &dyn std::fmt::Display| error.to_string();
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|e| text(&e))?;
        let key: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let listener = std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .map_err(|e| text(&e))?;
        listener.set_nonblocking(true).map_err(|e| text(&e))?;
        let host = listener.local_addr().map_err(|e| text(&e))?.to_string();
        let url = format!("http://{host}/{key}/");
        let (sender, asked) = bounded(4);
        let (close, closing) = mpsc::unbounded_channel();
        let closed = Arc::new(AtomicBool::new(false));
        let server = Arc::new(Server {
            host,
            key,
            asked: sender,
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| text(&e))?;
        let ended = closed.clone();
        std::thread::Builder::new()
            .name("sign-in-page".to_owned())
            .spawn(move || {
                if let Err(error) = runtime.block_on(serve(listener, server, closing)) {
                    bevy::log::warn!("[sign-in] the page ended: {error}");
                }
                ended.store(true, Ordering::Release);
            })
            .map_err(|e| text(&e))?;
        Ok(Self {
            url,
            asked,
            close,
            closed,
        })
    }

    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    pub(crate) fn next(&self) -> Option<Asked> {
        self.asked.try_recv().ok()
    }

    pub(crate) fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// End the server once the page had time to show the outcome.
    pub(crate) fn close_after(&self, time: Duration) {
        let _ = self.close.send(time);
    }
}

async fn serve(
    listener: std::net::TcpListener,
    server: Arc<Server>,
    mut closing: mpsc::UnboundedReceiver<Duration>,
) -> std::io::Result<()> {
    let base = format!("/{}", server.key);
    let router = Router::new()
        .route(&format!("{base}/"), get(show))
        .route(&format!("{base}/address"), post(address))
        .route(&format!("{base}/signature"), post(signature))
        .layer(DefaultBodyLimit::max(4096))
        .with_state(server);
    let listener = tokio::net::TcpListener::from_std(listener)?;
    tokio::select! {
        ended = async { axum::serve(listener, router).await } => ended,
        () = async {
            // `None`: the application dropped the page.
            if let Ok(Some(time)) = tokio::time::timeout(OPEN_FOR, closing.recv()).await {
                tokio::time::sleep(time).await;
            }
        } => Ok(()),
    }
}

/// A page elsewhere may point a name of its own at this computer.
fn from_here(server: &Server, headers: &HeaderMap) -> bool {
    headers.get(header::HOST).map(HeaderValue::as_bytes) == Some(server.host.as_bytes())
}

async fn show(State(server): State<Arc<Server>>, headers: HeaderMap) -> Response {
    if !from_here(&server, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
                 img-src data:; connect-src 'self'; base-uri 'none'; form-action 'none'; \
                 frame-ancestors 'none'",
            ),
        ],
        PAGE,
    )
        .into_response()
}

#[derive(Deserialize)]
struct Said {
    value: String,
}

async fn address(state: State<Arc<Server>>, headers: HeaderMap, said: Json<Said>) -> Response {
    ask(&state, &headers, |answer| Asked::Address {
        address: said.0.value,
        answer,
    })
    .await
}

async fn signature(state: State<Arc<Server>>, headers: HeaderMap, said: Json<Said>) -> Response {
    ask(&state, &headers, |answer| Asked::Signature {
        signature: said.0.value,
        answer,
    })
    .await
}

async fn ask(
    server: &Server,
    headers: &HeaderMap,
    asked: impl FnOnce(Answer) -> Asked,
) -> Response {
    let origin = format!("http://{}", server.host);
    if !from_here(server, headers)
        || headers.get(header::ORIGIN).map(HeaderValue::as_bytes) != Some(origin.as_bytes())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let (sender, receiver) = oneshot::channel();
    if server.asked.try_send(asked(Answer(Some(sender)))).is_err() {
        return (StatusCode::SERVICE_UNAVAILABLE, "LunCoSim is busy.").into_response();
    }
    match tokio::time::timeout(HOST_ANSWERS, receiver).await {
        Ok(Ok(Ok(value))) => value.into_response(),
        Ok(Ok(Err(why))) => (StatusCode::UNPROCESSABLE_ENTITY, why).into_response(),
        _ => (StatusCode::GATEWAY_TIMEOUT, "The server did not answer.").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The status and body of a request to the page's server.
    fn send(page: &Page, path: &str, origin: Option<&str>, host: Option<&str>) -> (u16, String) {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let url = format!("{}{path}", page.url());
        let mut answer = if let Some(origin) = origin {
            agent
                .post(&url)
                .header("origin", origin)
                .content_type("application/json")
                .send(r#"{ "value": "abc" }"#)
        } else {
            let mut request = agent.get(&url);
            if let Some(host) = host {
                request = request.header("host", host);
            }
            request.call()
        }
        .unwrap();
        (
            answer.status().as_u16(),
            answer.body_mut().read_to_string().unwrap(),
        )
    }

    #[test]
    fn only_the_page_itself_is_heard() {
        let page = Page::open().unwrap();
        let origin = page.url().rsplitn(3, '/').last().unwrap().to_owned();
        assert_eq!(send(&page, "", None, None).0, 200);
        assert_eq!(send(&page, "", None, Some("evil.example")).0, 403);
        assert_eq!(send(&page, "../wrong/", None, None).0, 404);
        assert_eq!(
            send(&page, "address", Some("https://evil.example"), None).0,
            403
        );
        assert!(page.next().is_none(), "nothing reached the application");

        std::thread::scope(|scope| {
            let answer = scope.spawn(|| send(&page, "address", Some(&origin), None));
            let mut asked = None;
            while asked.is_none() {
                asked = page.next();
                std::thread::sleep(Duration::from_millis(5));
            }
            let Some(Asked::Address {
                address,
                answer: mut to,
            }) = asked
            else {
                panic!("the address was asked");
            };
            assert_eq!(address, "abc");
            to.send(Err("no".to_owned()));
            assert_eq!(answer.join().unwrap(), (422, "no".to_owned()));
        });

        page.close_after(Duration::ZERO);
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while !page.closed() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(page.closed());
    }
}
