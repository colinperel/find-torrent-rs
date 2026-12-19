//! The one place the HTTP transport's safety settings live.
//!
//! Environment and system proxies are ignored (one would carry credentials to
//! a third party), redirects are never followed (one could cross origins with
//! a credential attached), and the client never replays a request on its own.
//! Bodies are read through a wire and decoded size cap, and error text never
//! carries upstream bodies, URLs, or transport error strings.

use std::io::{self, Write};
use std::time::Duration;

use flate2::write::MultiGzDecoder;
use reqwest::header::{ACCEPT, ACCEPT_ENCODING, CONTENT_ENCODING, HeaderMap, HeaderValue};
use reqwest::{Client, Response, redirect, retry};

use crate::formatting::grouped;

/// 400 default rows can average ~20 KiB of JSON each before hitting this.
pub const MAX_JSON_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// Upper bound on the connection setup budget, whatever the read budget.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Idle keep-alive connections kept per host.
pub const MAX_IDLE_CONNECTIONS: usize = 20;
/// How long an idle keep-alive connection is kept for reuse.
pub const IDLE_CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);

/// Admit slow, progressing downloads across multiple idle windows, without
/// letting a trickling body monopolize a connection for the full search.
pub(crate) fn transfer_budget(idle: Duration) -> Duration {
    idle.saturating_mul(4)
}

/// A client with no attached credentials, proxies, redirects, or retries.
///
/// A fixed read budget can use reqwest's native timer. A caller with variable
/// budgets must instead bound the wait for headers and pass the body budget
/// to [`bounded_json`] to keep one connection pool across operations.
///
/// Neither approach observes partial headers or separates writes from header
/// reads. The header timer includes connect and write time (180 s by default
/// for Prowlarr, not httpx's dedicated 10 s write budget); if it fires before
/// the connect timer, only a generic `Timeout` can be reported.
///
/// Requests accept JSON and gzip. Credentials belong on individual requests.
pub(crate) fn safe_http_client(read_timeout: Option<Duration>) -> Result<Client, String> {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    // Decode ourselves so even one compressed chunk cannot allocate unbounded output.
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    let builder = Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        // The default policy replays requests after some protocol NACKs.
        .retry(retry::never())
        .referer(false)
        .connect_timeout(CONNECT_TIMEOUT)
        .pool_max_idle_per_host(MAX_IDLE_CONNECTIONS)
        .pool_idle_timeout(IDLE_CONNECTION_TIMEOUT)
        .default_headers(headers)
        .user_agent(concat!("find-torrent/", env!("CARGO_PKG_VERSION")));
    let builder = match read_timeout {
        Some(timeout) => builder
            .read_timeout(timeout)
            .timeout(transfer_budget(timeout)),
        None => builder,
    };
    builder
        .build()
        .map_err(|_| "cannot initialize the HTTP client".to_owned())
}

/// A failed transport operation, classified without upstream text.
#[derive(Debug, Clone, Copy)]
pub(crate) enum TransportFailure {
    Timeout(&'static str),
    Connection(&'static str),
}

impl TransportFailure {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Timeout(name) | Self::Connection(name) => name,
        }
    }
}

pub(crate) fn transport_kind(error: &reqwest::Error) -> TransportFailure {
    if error.is_timeout() {
        TransportFailure::Timeout(if error.is_connect() {
            "ConnectTimeout"
        } else {
            "Timeout"
        })
    } else {
        TransportFailure::Connection(if error.is_connect() {
            "ConnectError"
        } else if error.is_body() || error.is_decode() {
            "ReadError"
        } else if error.is_builder() {
            "InvalidRequest"
        } else {
            "RemoteProtocolError"
        })
    }
}

/// Why a body could not be read.
#[derive(Debug)]
pub(crate) enum BodyError {
    /// The connection failed mid-body; the payload names the failure kind.
    Transport(TransportFailure),
    /// The body was refused; the message is credential-safe and final.
    Rejected(String),
}

/// Parse a JSON body read within the wire and decoded size caps. With no
/// per-operation `read_timeout`, rely on the client for body read timeouts.
///
/// The status is the caller's to check first. Rejections name `service` and
/// `action` (for example "TVmaze", "fetching a schedule") but never the body;
/// a transport failure is named by kind only, for the caller to phrase.
pub(crate) async fn bounded_json(
    response: Response,
    service: &str,
    action: &str,
    read_timeout: Option<Duration>,
) -> Result<serde_json::Value, BodyError> {
    let body = read_bounded(response, service, action, read_timeout).await?;
    crate::wire_json::from_slice(&body)
        .map_err(|_| BodyError::Rejected(format!("{service} returned invalid JSON while {action}")))
}

/// Read the raw body, abandoning it as soon as either cap is exceeded.
async fn read_bounded(
    mut response: Response,
    service: &str,
    action: &str,
    read_timeout: Option<Duration>,
) -> Result<Vec<u8>, BodyError> {
    let reject =
        |what: &str| BodyError::Rejected(format!("{service} returned {what} while {action}"));
    let too_large = || {
        BodyError::Rejected(format!(
            "{service} response exceeds the {}-byte limit while {action}",
            grouped(MAX_JSON_RESPONSE_BYTES as u64)
        ))
    };
    let mut encodings = response.headers().get_all(CONTENT_ENCODING).iter();
    let gzip = match (encodings.next(), encodings.next()) {
        (None, _) => false,
        (Some(value), None) => {
            match value
                .to_str()
                .map(|v| v.trim().to_ascii_lowercase())
                .as_deref()
            {
                Ok("identity") => false,
                Ok("gzip") => true,
                _ => return Err(reject("unsupported content encoding")),
            }
        }
        (Some(_), Some(_)) => return Err(reject("unsupported content encoding")),
    };
    let mut decoder = gzip.then(|| MultiGzDecoder::new(CappedBuffer::default()));
    let mut body = CappedBuffer::default();
    let mut wire = 0usize;
    loop {
        let read = response.chunk();
        let chunk = match read_timeout {
            Some(timeout) => tokio::time::timeout(timeout, read)
                .await
                .map_err(|_| BodyError::Transport(TransportFailure::Timeout("Timeout")))?,
            None => read.await,
        }
        .map_err(|e| BodyError::Transport(transport_kind(&e)))?;
        let Some(chunk) = chunk else { break };
        wire += chunk.len();
        if wire > MAX_JSON_RESPONSE_BYTES {
            return Err(too_large());
        }
        let written = match decoder.as_mut() {
            // Flush so output the decoder still buffers meets the cap now,
            // not when a stream that may never end finishes.
            Some(decoder) => decoder.write_all(&chunk).and_then(|()| decoder.flush()),
            None => body.write_all(&chunk),
        };
        if written.is_err() {
            return Err(
                match decoder.as_ref().map_or(&body, |d| d.get_ref()).exceeded {
                    true => too_large(),
                    false => reject("invalid gzip data"),
                },
            );
        }
    }
    match decoder {
        None => Ok(body.bytes),
        Some(mut decoder) => match decoder.try_finish() {
            Ok(()) => Ok(std::mem::take(&mut decoder.get_mut().bytes)),
            Err(_) if decoder.get_ref().exceeded => Err(too_large()),
            Err(_) => Err(reject("invalid gzip data")),
        },
    }
}

/// A sink that refuses to grow past [`MAX_JSON_RESPONSE_BYTES`].
#[derive(Default)]
struct CappedBuffer {
    bytes: Vec<u8>,
    exceeded: bool,
}

impl Write for CappedBuffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.bytes.len() + data.len() > MAX_JSON_RESPONSE_BYTES {
            self.exceeded = true;
            return Err(io::Error::other("response size limit exceeded"));
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
