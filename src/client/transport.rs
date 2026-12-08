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

/// A client with no attached credentials, proxies, redirects, or retries.
///
/// `read_timeout` limits the wait for complete response headers and each body
/// frame, not the total download. Unlike httpx, reqwest starts the header timer
/// before connecting and does not reset it for partial headers. It has no
/// separate write timeout: stalled writes share that first budget (180 s by
/// default for Prowlarr, not httpx's 10 s). If the header timer wins the race
/// with the connect timer, reqwest reports only `Timeout`; only explicit
/// connect errors can be retried.
///
/// Requests accept JSON and gzip; read bodies with [`bounded_json`].
/// Credentials belong on individual requests.
pub(crate) fn safe_http_client(read_timeout: Duration) -> Result<Client, String> {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    // Decode ourselves so even one compressed chunk cannot allocate unbounded output.
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        // The default policy replays requests after some protocol NACKs.
        .retry(retry::never())
        .referer(false)
        .connect_timeout(read_timeout.min(CONNECT_TIMEOUT))
        .read_timeout(read_timeout)
        .pool_max_idle_per_host(MAX_IDLE_CONNECTIONS)
        .pool_idle_timeout(IDLE_CONNECTION_TIMEOUT)
        .default_headers(headers)
        .user_agent(concat!("find-torrent/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| "cannot initialize the HTTP client".to_owned())
}

/// A failed transport operation, named without upstream text.
pub(crate) fn transport_kind(error: &reqwest::Error) -> &'static str {
    if error.is_connect() {
        if error.is_timeout() {
            "ConnectTimeout"
        } else {
            "ConnectError"
        }
    } else if error.is_timeout() {
        "Timeout"
    } else if error.is_body() || error.is_decode() {
        "ReadError"
    } else if error.is_builder() {
        "InvalidRequest"
    } else {
        "RemoteProtocolError"
    }
}

/// Why a body could not be read.
#[derive(Debug)]
pub(crate) enum BodyError {
    /// The connection failed mid-body; the payload names the failure kind.
    Transport(&'static str),
    /// The body was refused; the message is credential-safe and final.
    Rejected(String),
}

/// Parse a JSON body read within the wire and decoded size caps.
///
/// The status is the caller's to check first. Rejections name `service` and
/// `action` (for example "TVmaze", "fetching a schedule") but never the body;
/// a transport failure is named by kind only, for the caller to phrase.
pub(crate) async fn bounded_json(
    response: Response,
    service: &str,
    action: &str,
) -> Result<serde_json::Value, BodyError> {
    let body = read_bounded(response, service, action).await?;
    serde_json::from_slice(&body)
        .map_err(|_| BodyError::Rejected(format!("{service} returned invalid JSON while {action}")))
}

/// Read the raw body, abandoning it as soon as either cap is exceeded.
async fn read_bounded(
    mut response: Response,
    service: &str,
    action: &str,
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
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| BodyError::Transport(transport_kind(&e)))?
    {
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
