//! Small native transport primitives shared by asset consumers.
//!
//! This crate deliberately stops at HTTP request policy and byte transfer. It
//! does not know about manifests, archives, image formats, or dataset state, so
//! a UI update check and the networking byte plane do not inherit the offline
//! asset baker's dependency graph.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use lunco_settings::DownloadSettings;
    use std::fmt;
    use std::io::{Cursor, Read, Seek, SeekFrom, Write};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use ureq::unversioned::{
        resolver::DefaultResolver,
        transport::{
            Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport,
            time::Duration as TransportDuration,
        },
    };

    /// Maximum interval ureq waits for the next body bytes.
    pub const BODY_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
    /// Timeout for establishing a TCP/TLS connection.
    pub const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
    /// Timeout for sending request headers on an established connection.
    pub const SEND_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
    /// Timeout for receiving response headers.
    pub const RECV_RESPONSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

    /// TLS for outbound requests: certificates are verified against the
    /// operating system trust store, so a root the machine trusts, such as an
    /// antivirus HTTPS scanner or a corporate proxy, is honored as it is by
    /// the system's other clients.
    pub fn tls_config() -> ureq::tls::TlsConfig {
        ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build()
    }

    /// Returns whether a failed request is worth trying again.
    pub fn is_retryable_download_error(error: &ureq::Error) -> bool {
        match error {
            ureq::Error::StatusCode(code) => matches!(code, 408 | 425 | 429 | 500..=599),
            ureq::Error::Io(_)
            | ureq::Error::Timeout(_)
            | ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::Protocol(_) => true,
            _ => false,
        }
    }

    /// Run one retryable operation under the application-wide download policy.
    ///
    /// `max_attempts` is the total number of requests, including the first
    /// one. `should_continue` is checked while waiting so an owned task can
    /// cancel promptly.
    pub fn retry_with_backoff<T, E, Operation, Retryable, Continue>(
        settings: &DownloadSettings,
        mut operation: Operation,
        mut retryable: Retryable,
        mut should_continue: Continue,
    ) -> Result<T, E>
    where
        Operation: FnMut() -> Result<T, E>,
        Retryable: FnMut(&E) -> bool,
        Continue: FnMut() -> bool,
    {
        let schedule = retry_schedule(settings);
        retry_with_schedule(
            &schedule,
            &mut operation,
            &mut retryable,
            &mut should_continue,
        )
    }

    fn retry_schedule(settings: &DownloadSettings) -> Vec<std::time::Duration> {
        (1..settings.max_attempts.max(1))
            .map(|attempt| settings.retry_delay(attempt))
            .collect()
    }

    fn retry_with_schedule<T, E>(
        schedule: &[std::time::Duration],
        mut operation: impl FnMut() -> Result<T, E>,
        mut retryable: impl FnMut(&E) -> bool,
        mut should_continue: impl FnMut() -> bool,
    ) -> Result<T, E> {
        for attempt in 0..=schedule.len() {
            match operation() {
                Ok(value) => return Ok(value),
                Err(error) if attempt < schedule.len() && retryable(&error) => {
                    if !should_continue() {
                        return Err(error);
                    }
                    let deadline = std::time::Instant::now() + schedule[attempt];
                    while std::time::Instant::now() < deadline {
                        if !should_continue() {
                            return Err(error);
                        }
                        let remaining =
                            deadline.saturating_duration_since(std::time::Instant::now());
                        std::thread::sleep(remaining.min(std::time::Duration::from_millis(100)));
                    }
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("a retry schedule always performs at least one attempt")
    }

    /// A reusable native HTTP client for small, explicitly bounded responses.
    /// Authorization, methods, endpoint selection and redirects are caller policy.
    pub struct HttpClient(ureq::Agent);

    /// A complete bounded response. Header values retain their wire bytes.
    pub struct HttpResponse {
        /// HTTP response status, including non-success statuses.
        pub status: u16,
        /// Response headers in wire representation.
        pub headers: Vec<(String, Vec<u8>)>,
        /// Response body.
        pub body: Vec<u8>,
    }

    /// Transport failure category without echoing private request headers or URLs.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum HttpError {
        /// Invalid method, URL, or header.
        InvalidRequest,
        /// The request exceeded its deadline.
        Timeout,
        /// DNS lookup failed.
        HostNotFound,
        /// Connection establishment failed.
        Connection,
        /// TLS negotiation or certificate validation failed.
        Tls,
        /// A native HTTP transport error.
        Transport,
        /// The response exceeded the admitted byte budget or could not be read.
        Body,
    }

    impl HttpClient {
        /// Create a client with an explicit whole-request deadline and redirect budget.
        pub fn new(deadline: std::time::Duration, max_redirects: u32) -> Self {
            Self(
                ureq::Agent::config_builder()
                    .timeout_global(Some(deadline))
                    .max_redirects(max_redirects)
                    .http_status_as_error(false)
                    .tls_config(tls_config())
                    .build()
                    .into(),
            )
        }

        /// Issue an HTTP method with caller-supplied headers and optional body.
        /// Large downloads use the streaming operation instead of this byte API.
        pub fn request(
            &self,
            method: &str,
            url: &str,
            headers: &[(String, String)],
            body: Option<&[u8]>,
            max_bytes: u64,
        ) -> Result<HttpResponse, HttpError> {
            let mut builder = ureq::http::Request::builder().method(method).uri(url);
            for (name, value) in headers {
                builder = builder.header(name.as_str(), value.as_str());
            }
            let response = match body {
                Some(body) => self
                    .0
                    .run(builder.body(body).map_err(|_| HttpError::InvalidRequest)?),
                None => self
                    .0
                    .run(builder.body(()).map_err(|_| HttpError::InvalidRequest)?),
            };
            let mut response = response.map_err(|error| match error {
                ureq::Error::Timeout(_) => HttpError::Timeout,
                ureq::Error::HostNotFound => HttpError::HostNotFound,
                ureq::Error::ConnectionFailed => HttpError::Connection,
                ureq::Error::Rustls(_) => HttpError::Tls,
                _ => HttpError::Transport,
            })?;
            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
                .collect();
            // ureq refuses a body that reaches its limit, so allow one byte
            // more and hold the reply to `max_bytes` here.
            let body = response
                .body_mut()
                .with_config()
                .limit(max_bytes.saturating_add(1))
                .read_to_vec()
                .map_err(|_| HttpError::Body)?;
            if body.len() as u64 > max_bytes {
                return Err(HttpError::Body);
            }
            Ok(HttpResponse {
                status,
                headers,
                body,
            })
        }
    }

    impl HttpClient {
        /// GET bytes `start..=end` of `url`. The body is read only for a
        /// `206 Partial Content` reply, at most `end - start + 1` bytes; any
        /// other status comes back with an empty body.
        pub fn get_range(
            &self,
            url: &str,
            start: u64,
            end: u64,
        ) -> Result<HttpResponse, HttpError> {
            let request = ureq::http::Request::builder()
                .method("GET")
                .uri(url)
                .header("Range", format!("bytes={start}-{end}"))
                .body(())
                .map_err(|_| HttpError::InvalidRequest)?;
            let mut response = self.0.run(request).map_err(|error| match error {
                ureq::Error::Timeout(_) => HttpError::Timeout,
                ureq::Error::HostNotFound => HttpError::HostNotFound,
                ureq::Error::ConnectionFailed => HttpError::Connection,
                ureq::Error::Rustls(_) => HttpError::Tls,
                _ => HttpError::Transport,
            })?;
            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
                .collect();
            let body = if status == 206 {
                response
                    .body_mut()
                    .with_config()
                    // One byte over the range, as in `request`; the caller
                    // checks the length it received.
                    .limit(end - start + 2)
                    .read_to_vec()
                    .map_err(|_| HttpError::Body)?
            } else {
                Vec::new()
            };
            Ok(HttpResponse {
                status,
                headers,
                body,
            })
        }
    }

    /// Failure reported by the shared resumable byte-transfer primitive.
    #[derive(Debug)]
    pub enum TransferError {
        /// The caller stopped the transfer.
        Cancelled,
        /// The HTTP request failed.
        Request(String),
        /// Reading the response body failed or ended before its advertised size.
        Body(String),
        /// The caller's output sink could not be reset or written.
        Write(String),
        /// The server returned a response that violates the resume contract.
        Protocol(String),
    }

    impl fmt::Display for TransferError {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::Cancelled => formatter.write_str("transfer cancelled"),
                Self::Request(error) => write!(formatter, "request failed: {error}"),
                Self::Body(error) => write!(formatter, "response body failed: {error}"),
                Self::Write(error) => write!(formatter, "output write failed: {error}"),
                Self::Protocol(error) => write!(formatter, "invalid transfer response: {error}"),
            }
        }
    }

    impl std::error::Error for TransferError {}

    /// Final byte counts for one successful transfer.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TransferStats {
        /// Number of bytes written to the sink.
        pub bytes_done: u64,
        /// Advertised total, or zero when the server did not provide one.
        pub bytes_total: u64,
    }

    enum ResumableTransferError {
        Request(ureq::Error),
        Body(ureq::Error),
        Write(String),
        Protocol(String),
        Cancelled,
    }

    fn resumable_transfer_error_is_retryable(error: &ResumableTransferError) -> bool {
        match error {
            ResumableTransferError::Request(error) | ResumableTransferError::Body(error) => {
                is_retryable_download_error(error)
            }
            ResumableTransferError::Write(_)
            | ResumableTransferError::Protocol(_)
            | ResumableTransferError::Cancelled => false,
        }
    }

    /// A partial response may be reused only with a strong entity validator and
    /// the exact complete length. Persist this alongside the private prefix.
    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    pub struct ResumeCheckpoint {
        /// Strong HTTP entity tag, including quotes.
        pub etag: String,
        /// Complete representation length.
        pub total: u64,
    }

    /// Transport-owned progress, retry and restart facts.
    pub enum TransferEvent<'a> {
        /// Starting a request (possibly a resumed request).
        Connecting {
            /// One-based request attempt.
            attempt: usize,
            /// Previously verified bytes to resume.
            offset: u64,
        },
        /// A transient failure is waiting for its next attempt.
        Retrying {
            /// Failed one-based attempt.
            attempt: usize,
            /// Time until the next request.
            delay: std::time::Duration,
            /// Transport diagnostic.
            detail: String,
        },
        /// New representation metadata, before any bytes are appended.
        Checkpoint(Option<ResumeCheckpoint>),
        /// A newly written chunk and complete transfer progress.
        Progress {
            /// Newly written bytes.
            chunk: &'a [u8],
            /// Complete received prefix length.
            done: u64,
            /// Expected complete length, or zero if unknown.
            total: u64,
        },
    }

    /// Capture the source revision and cooperative stop token for a transfer.
    #[derive(Default)]
    pub struct TransferOptions {
        /// Existing prefix metadata, if one was durably retained.
        pub checkpoint: Option<ResumeCheckpoint>,
        /// Caller-selected delays after each retryable failed request.
        /// An empty schedule performs exactly one request.
        pub retry_delays: Vec<std::time::Duration>,
        /// Cooperative cancellation, shared with the native transport.
        pub cancel: Option<Arc<AtomicBool>>,
    }

    fn cancelled(cancel: &Option<Arc<AtomicBool>>) -> bool {
        cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
    }

    #[derive(Debug)]
    struct IdleConnector(Option<Arc<AtomicBool>>);

    impl Connector<Box<dyn Transport>> for IdleConnector {
        type Out = IdleTransport;
        fn connect(
            &self,
            _: &ConnectionDetails,
            chained: Option<Box<dyn Transport>>,
        ) -> Result<Option<Self::Out>, ureq::Error> {
            Ok(chained.map(|inner| IdleTransport {
                inner,
                cancel: self.0.clone(),
            }))
        }
    }

    /// Retain ureq's TCP, TLS, proxy and request handling. Bound each wait for
    /// body bytes, rather than limiting the lifetime of a large response.
    #[derive(Debug)]
    struct IdleTransport {
        inner: Box<dyn Transport>,
        cancel: Option<Arc<AtomicBool>>,
    }

    impl Transport for IdleTransport {
        fn buffers(&mut self) -> &mut dyn Buffers {
            self.inner.buffers()
        }
        fn transmit_output(
            &mut self,
            amount: usize,
            timeout: NextTimeout,
        ) -> Result<(), ureq::Error> {
            self.inner.transmit_output(amount, timeout)
        }
        fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
            use std::time::{Duration, Instant};
            let budget = timeout
                .not_zero()
                .map(|value| *value)
                .unwrap_or(BODY_READ_TIMEOUT);
            let reason = if timeout.after.is_not_happening() {
                ureq::Timeout::RecvBody
            } else {
                timeout.reason
            };
            let deadline = Instant::now() + budget;
            loop {
                if cancelled(&self.cancel) {
                    return Err(ureq::Error::Io(std::io::Error::new(
                        std::io::ErrorKind::Interrupted,
                        "transfer cancelled",
                    )));
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(ureq::Error::Timeout(reason));
                }
                let slice = if self.cancel.is_some() {
                    remaining.min(Duration::from_millis(250))
                } else {
                    remaining
                };
                let wait = NextTimeout {
                    after: TransportDuration::Exact(slice),
                    reason,
                };
                match self.inner.await_input(wait) {
                    Err(ureq::Error::Timeout(_)) if slice < remaining => continue,
                    result => return result,
                }
            }
        }
        fn is_open(&mut self) -> bool {
            self.inner.is_open()
        }
        fn is_tls(&self) -> bool {
            self.inner.is_tls()
        }
    }

    fn strong_etag(response: &ureq::http::Response<ureq::Body>) -> Option<String> {
        let value = response.headers().get("etag")?.to_str().ok()?;
        (value.len() >= 2 && value.starts_with('"') && value.ends_with('"'))
            .then(|| value.to_owned())
    }

    fn content_length(response: &ureq::http::Response<ureq::Body>) -> Option<u64> {
        response
            .headers()
            .get("content-length")?
            .to_str()
            .ok()?
            .parse()
            .ok()
    }

    fn content_range(response: &ureq::http::Response<ureq::Body>) -> Option<(u64, u64, u64)> {
        let value = response.headers().get("content-range")?.to_str().ok()?;
        let (range, total) = value.strip_prefix("bytes ")?.split_once('/')?;
        let (start, end) = range.split_once('-')?;
        let (start, end, total) = (start.parse().ok()?, end.parse().ok()?, total.parse().ok()?);
        (start <= end && end < total).then_some((start, end, total))
    }

    /// Stream into a seekable sink, retaining only a prefix of the same HTTP
    /// representation. `reset` truncates the sink; the observer records the
    /// checkpoint before any bytes are written and may persist it across runs.
    pub fn download_to_writer<Writer, Reset, Observe>(
        url: &str,
        writer: &mut Writer,
        mut reset: Reset,
        mut observer: Observe,
        options: TransferOptions,
    ) -> Result<TransferStats, TransferError>
    where
        Writer: Write + Seek,
        Reset: FnMut(&mut Writer) -> Result<(), String>,
        Observe: FnMut(TransferEvent<'_>) -> Result<(), String>,
    {
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_send_request(Some(SEND_REQUEST_TIMEOUT))
            .timeout_recv_response(Some(RECV_RESPONSE_TIMEOUT))
            .timeout_recv_body(None)
            .tls_config(tls_config())
            .build();
        let agent = ureq::Agent::with_parts(
            config,
            DefaultConnector::default().chain(IdleConnector(options.cancel.clone())),
            DefaultResolver::default(),
        );
        let mut downloaded = writer
            .seek(SeekFrom::End(0))
            .map_err(|error| TransferError::Write(error.to_string()))?;
        let mut checkpoint = options.checkpoint;
        let mut total = checkpoint.as_ref().map_or(0, |checkpoint| checkpoint.total);
        if cancelled(&options.cancel) {
            return Err(TransferError::Cancelled);
        }
        if downloaded > 0 && downloaded == total && checkpoint.is_some() {
            return Ok(TransferStats {
                bytes_done: downloaded,
                bytes_total: total,
            });
        }
        let mut chunk = [0_u8; 64 * 1024];
        let mut attempt = 0;
        let result = retry_with_schedule(
            &options.retry_delays,
            || {
                attempt += 1;
                let result = (|| {
                    if cancelled(&options.cancel) {
                        return Err(ResumableTransferError::Cancelled);
                    }
                    // A prefix without a strong validator is not resumable.
                    if downloaded > 0 && !checkpoint.as_ref().is_some_and(|c| downloaded < c.total)
                    {
                        reset(writer).map_err(ResumableTransferError::Write)?;
                        downloaded = 0;
                        checkpoint = None;
                        total = 0;
                        observer(TransferEvent::Checkpoint(None))
                            .map_err(ResumableTransferError::Write)?;
                    }
                    observer(TransferEvent::Connecting {
                        attempt,
                        offset: downloaded,
                    })
                    .map_err(ResumableTransferError::Write)?;
                    let mut request = agent.get(url).header("Accept-Encoding", "identity");
                    if downloaded > 0 {
                        let saved = checkpoint.as_ref().expect("validated prefix checkpoint");
                        request = request
                            .header("Range", &format!("bytes={downloaded}-"))
                            .header("If-Range", &saved.etag);
                    }
                    let response = match request.call() {
                        Err(ureq::Error::StatusCode(416)) if downloaded > 0 => {
                            return Err(ResumableTransferError::Protocol("origin rejected the saved byte range; retry will start with a new representation".into()));
                        }
                        response => response.map_err(ResumableTransferError::Request)?,
                    };
                    let status = response.status().as_u16();
                    if status == 206 {
                        let Some(saved) = &checkpoint else {
                            return Err(ResumableTransferError::Protocol(
                                "unsolicited partial response".into(),
                            ));
                        };
                        let Some((start, end, response_total)) = content_range(&response) else {
                            return Err(ResumableTransferError::Protocol(
                                "invalid Content-Range".into(),
                            ));
                        };
                        if downloaded == 0
                            || start != downloaded
                            || end + 1 != saved.total
                            || response_total != saved.total
                            || strong_etag(&response).as_deref() != Some(saved.etag.as_str())
                            || content_length(&response)
                                .is_some_and(|length| length != end - start + 1)
                        {
                            return Err(ResumableTransferError::Protocol("resumed response does not match the saved representation and range".into()));
                        }
                        total = saved.total;
                    } else if status == 200 {
                        reset(writer).map_err(ResumableTransferError::Write)?;
                        downloaded = 0;
                        total = content_length(&response).unwrap_or(0);
                        checkpoint = strong_etag(&response)
                            .filter(|_| total > 0)
                            .map(|etag| ResumeCheckpoint { etag, total });
                        observer(TransferEvent::Checkpoint(checkpoint.clone()))
                            .map_err(ResumableTransferError::Write)?;
                    } else {
                        return Err(ResumableTransferError::Protocol(format!(
                            "HTTP {status} cannot complete byte fetch"
                        )));
                    }
                    let mut reader = response.into_body().into_reader();
                    loop {
                        if cancelled(&options.cancel) {
                            return Err(ResumableTransferError::Cancelled);
                        }
                        let count = reader
                            .read(&mut chunk)
                            .map_err(|error| ResumableTransferError::Body(error.into()))?;
                        if count == 0 {
                            break;
                        }
                        let next = downloaded.checked_add(count as u64).ok_or_else(|| {
                            ResumableTransferError::Protocol("response length overflow".into())
                        })?;
                        if total != 0 && next > total {
                            return Err(ResumableTransferError::Protocol(
                                "response exceeded advertised length".into(),
                            ));
                        }
                        writer
                            .write_all(&chunk[..count])
                            .map_err(|error| ResumableTransferError::Write(error.to_string()))?;
                        downloaded = next;
                        observer(TransferEvent::Progress {
                            chunk: &chunk[..count],
                            done: downloaded,
                            total,
                        })
                        .map_err(ResumableTransferError::Write)?;
                    }
                    if total != 0 && downloaded != total {
                        return Err(ResumableTransferError::Body(
                            std::io::Error::new(
                                std::io::ErrorKind::UnexpectedEof,
                                format!("received {downloaded} of {total} bytes"),
                            )
                            .into(),
                        ));
                    }
                    Ok(())
                })();
                if cancelled(&options.cancel) {
                    return Err(ResumableTransferError::Cancelled);
                }
                if let Err(error) = &result {
                    if attempt <= options.retry_delays.len()
                        && resumable_transfer_error_is_retryable(error)
                    {
                        let detail = match error {
                            ResumableTransferError::Request(e)
                            | ResumableTransferError::Body(e) => e.to_string(),
                            _ => unreachable!(),
                        };
                        observer(TransferEvent::Retrying {
                            attempt,
                            delay: options.retry_delays[attempt - 1],
                            detail,
                        })
                        .map_err(ResumableTransferError::Write)?;
                    }
                }
                result
            },
            resumable_transfer_error_is_retryable,
            || !cancelled(&options.cancel),
        );
        if cancelled(&options.cancel) {
            return Err(TransferError::Cancelled);
        }
        result
            .map(|()| TransferStats {
                bytes_done: downloaded,
                bytes_total: total,
            })
            .map_err(|error| match error {
                ResumableTransferError::Request(error) => TransferError::Request(error.to_string()),
                ResumableTransferError::Body(error) => TransferError::Body(error.to_string()),
                ResumableTransferError::Write(error) => TransferError::Write(error),
                ResumableTransferError::Protocol(error) => TransferError::Protocol(error),
                ResumableTransferError::Cancelled => TransferError::Cancelled,
            })
    }

    /// Fetch a complete response with representation-safe retries.
    pub fn download_bytes_with_resume(
        url: &str,
        settings: &DownloadSettings,
    ) -> Result<Vec<u8>, String> {
        let mut sink = Cursor::new(Vec::new());
        download_to_writer(
            url,
            &mut sink,
            |sink| {
                sink.get_mut().clear();
                sink.set_position(0);
                Ok(())
            },
            |_| Ok(()),
            TransferOptions {
                retry_delays: retry_schedule(settings),
                ..Default::default()
            },
        )
        .map(|_| sink.into_inner())
        .map_err(|error| error.to_string())
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod range;
#[cfg(not(target_arch = "wasm32"))]
pub use range::RangeReader;

#[cfg(not(target_arch = "wasm32"))]
pub use native::{
    BODY_READ_TIMEOUT, CONNECT_TIMEOUT, HttpClient, HttpError, HttpResponse, RECV_RESPONSE_TIMEOUT,
    ResumeCheckpoint, SEND_REQUEST_TIMEOUT, TransferError, TransferEvent, TransferOptions,
    TransferStats, download_bytes_with_resume, download_to_writer, is_retryable_download_error,
    retry_with_backoff, tls_config,
};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn a_reply_of_exactly_the_limit_is_accepted_and_one_more_byte_is_not() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0u8; 4096];
                let _ = stream.read(&mut request);
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata",
                    )
                    .unwrap();
            }
        });
        let client = HttpClient::new(std::time::Duration::from_secs(10), 0);
        let reply = client.request("GET", &url, &[], None, 4).unwrap();
        assert_eq!(reply.body, b"data");
        assert_eq!(
            client.request("GET", &url, &[], None, 3).err(),
            Some(HttpError::Body)
        );
    }
    use lunco_settings::DownloadSettings;

    #[test]
    fn bounded_http_methods_return_status_headers_and_enforce_body_budget() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for (method, response) in [
                (
                    "HEAD",
                    "HTTP/1.1 200 OK\r\nContent-Length: 8\r\nX-Fixture: yes\r\nConnection: close\r\n\r\n",
                ),
                (
                    "GET",
                    "HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\n12345678",
                ),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 1024];
                let size = stream.read(&mut request).unwrap();
                assert!(String::from_utf8_lossy(&request[..size]).starts_with(method));
                stream.write_all(response.as_bytes()).unwrap();
            }
        });
        let client = HttpClient::new(std::time::Duration::from_secs(5), 0);
        let head = client.request("HEAD", &url, &[], None, 4).unwrap();
        assert_eq!(head.status, 200);
        assert!(head.body.is_empty());
        assert!(
            head.headers
                .iter()
                .any(|(name, value)| name == "x-fixture" && value == b"yes")
        );
        assert!(matches!(
            client.request("GET", &url, &[], None, 4),
            Err(HttpError::Body)
        ));
        server.join().unwrap();
    }

    #[test]
    fn retry_classification_keeps_not_found_terminal() {
        assert!(is_retryable_download_error(&ureq::Error::ConnectionFailed));
        assert!(is_retryable_download_error(&ureq::Error::StatusCode(503)));
        assert!(!is_retryable_download_error(&ureq::Error::StatusCode(404)));
    }

    #[test]
    fn shared_retry_policy_retries_transient_operations_only_to_success() {
        let settings = DownloadSettings {
            max_attempts: 3,
            retry_initial_delay_secs: 0,
            ..Default::default()
        };
        let mut calls = 0;
        let value = retry_with_backoff(
            &settings,
            || {
                calls += 1;
                if calls < 3 { Err("transient") } else { Ok(42) }
            },
            |error| *error == "transient",
            || true,
        )
        .expect("the final configured attempt succeeds");
        assert_eq!(value, 42);
        assert_eq!(calls, 3);
    }

    #[test]
    fn shared_retry_policy_stops_on_non_retryable_or_cancelled_errors() {
        let settings = DownloadSettings {
            max_attempts: 5,
            retry_initial_delay_secs: 1,
            ..Default::default()
        };
        let mut non_retryable_calls = 0;
        let error = retry_with_backoff(
            &settings,
            || {
                non_retryable_calls += 1;
                Err::<(), _>("permanent")
            },
            |_| false,
            || true,
        )
        .expect_err("a permanent error is not retried");
        assert_eq!(error, "permanent");
        assert_eq!(non_retryable_calls, 1);

        let mut cancelled_calls = 0;
        let error = retry_with_backoff(
            &settings,
            || {
                cancelled_calls += 1;
                Err::<(), _>("transient")
            },
            |_| true,
            || false,
        )
        .expect_err("cancellation returns the current operation error");
        assert_eq!(error, "transient");
        assert_eq!(cancelled_calls, 1);
    }

    #[test]
    fn rejected_resume_range_is_a_terminal_representation_error() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let count = stream.read(&mut request).unwrap();
            assert!(
                String::from_utf8_lossy(&request[..count])
                    .to_ascii_lowercase()
                    .contains("range: bytes=3-")
            );
            stream.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let mut sink = std::io::Cursor::new(b"abc".to_vec());
        let result = download_to_writer(
            &url,
            &mut sink,
            |sink| {
                sink.get_mut().clear();
                sink.set_position(0);
                Ok(())
            },
            |_| Ok(()),
            TransferOptions {
                checkpoint: Some(ResumeCheckpoint {
                    etag: "\"fixture\"".into(),
                    total: 6,
                }),
                ..Default::default()
            },
        );
        assert!(matches!(result, Err(TransferError::Protocol(_))));
        server.join().unwrap();
    }

    #[test]
    fn resumed_response_must_match_original_entity() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for (index, response) in [
                b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nETag: \"a\"\r\nConnection: close\r\n\r\nabc".as_slice(),
                b"HTTP/1.1 206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6\r\nETag: \"b\"\r\nConnection: close\r\n\r\nxyz".as_slice(),
            ].into_iter().enumerate() {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut request = [0u8; 4096];
                let count = stream.read(&mut request).unwrap();
                if index == 1 {
                    let text = String::from_utf8_lossy(&request[..count]).to_ascii_lowercase();
                    assert!(text.contains("if-range: \"a\""));
                }
                stream.write_all(response).unwrap();
            }
        });
        let settings = DownloadSettings {
            max_attempts: 2,
            retry_initial_delay_secs: 0,
            ..Default::default()
        };
        let error = download_bytes_with_resume(&url, &settings).unwrap_err();
        assert!(error.contains("saved representation"), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn byte_download_resumes_a_truncated_response() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let address = listener.local_addr().expect("read test server address");
        let server = std::thread::spawn(move || {
            for (index, expected_range) in [None, Some("bytes=3-")].into_iter().enumerate() {
                let (mut stream, _) = listener.accept().expect("accept byte request");
                let mut request = Vec::new();
                loop {
                    let mut chunk = [0_u8; 256];
                    let length = stream.read(&mut chunk).expect("read byte request");
                    request.extend_from_slice(&chunk[..length]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&request).to_ascii_lowercase();
                match expected_range {
                    Some(range) => assert!(request.contains(&format!("range: {range}"))),
                    None => assert!(!request.contains("range:")),
                }
                if index == 0 {
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nETag: \"fixture\"\r\n\r\nabc")
                        .expect("write truncated response");
                } else {
                    stream
                        .write_all(
                            b"HTTP/1.1 206 Partial Content\r\nContent-Length: 7\r\nContent-Range: bytes 3-9/10\r\nETag: \"fixture\"\r\n\r\ndefghij",
                        )
                        .expect("write resumed response");
                }
            }
        });

        let settings = DownloadSettings {
            max_attempts: 2,
            retry_initial_delay_secs: 0,
            ..Default::default()
        };
        let bytes = download_bytes_with_resume(&format!("http://{address}"), &settings)
            .expect("truncated body resumes from the received prefix");
        server.join().expect("resume server completed");
        assert_eq!(bytes, b"abcdefghij");
    }
}
