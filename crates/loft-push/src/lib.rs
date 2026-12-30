//! Sends Web Push: encryption by RFC 8291, sender identity (VAPID) by RFC 8292.

mod encrypt;
mod host;
mod vapid;

#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use reqwest::header::{AUTHORIZATION, CONTENT_ENCODING, CONTENT_TYPE, HeaderMap, RETRY_AFTER};
use reqwest::{Client, StatusCode, Url};
use zeroize::Zeroize;

/// Every push service accepts a body of 4096 bytes. This leaves room for encryption.
pub const MAX_PAYLOAD: usize = 3900;

const TIME_LIMIT: Duration = Duration::from_secs(10);
/// Only the reason of a refusal is read.
const MAX_REASON: usize = 512;
/// The longest delay a push service can ask for, so that a bad answer cannot stop pushes.
const MAX_DELAY: Duration = Duration::from_secs(24 * 60 * 60);

/// What a device gives to those who may wake it. All parts of it are secret: together they let
/// anybody send to the device.
#[derive(Clone)]
pub struct Subscription {
    pub endpoint: String,
    /// The public key of the browser, an uncompressed P-256 point.
    pub p256dh: [u8; 65],
    pub auth: [u8; 16],
    /// The device made this P-256 key for its subscription and shares it with its attic.
    pub vapid_private: [u8; 32],
}

/// Shows only the push host: the rest of the endpoint is a secret address.
impl fmt::Debug for Subscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let url = Url::parse(&self.endpoint).ok();
        let host = url.as_ref().and_then(Url::host_str).unwrap_or("?");
        write!(f, "Subscription({host}, ..)")
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.endpoint.zeroize();
        self.auth.zeroize();
        self.vapid_private.zeroize();
    }
}

impl Subscription {
    /// Whether `send` could use this. Check it before storing what another device sent.
    pub fn check(&self) -> Result<(), Invalid> {
        host::check(&self.endpoint)?;
        encrypt::check_key(&self.p256dh)?;
        vapid::check_key(&self.vapid_private)
    }
}

/// Why a subscription, or the address of the sender, cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Invalid {
    /// The endpoint is not an https address of a known push service.
    Endpoint,
    BrowserKey,
    VapidKey,
    /// The contact must be an https address, without an account name.
    Contact,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Endpoint => "the endpoint is not a known push service",
            Self::BrowserKey => "the key of the browser is not valid",
            Self::VapidKey => "the VAPID key is not valid",
            Self::Contact => "the contact must be an https address",
        })
    }
}

impl std::error::Error for Invalid {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    VeryLow,
    Low,
    Normal,
    /// Wakes a sleeping phone at once.
    High,
}

impl Urgency {
    fn as_str(self) -> &'static str {
        match self {
            Self::VeryLow => "very-low",
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The push service has it. This does not say that the device got it.
    Accepted,
    /// The subscription has ended. Delete it.
    Gone,
    /// Send less. Known before sending if the payload is over [`MAX_PAYLOAD`].
    TooLarge,
    /// The service is busy or out of reach. `after` is the delay it asked for.
    TryLater { after: Option<Duration> },
    /// Nothing was sent, because the subscription is not valid. Delete it.
    Invalid(Invalid),
    /// The service said no. The same request would fail again.
    Refused { status: u16, reason: String },
}

/// Keeps connections to the push services open between messages.
#[derive(Debug)]
pub struct Sender {
    client: Client,
    contact: String,
}

impl Sender {
    /// `contact` tells push services who runs this sender, for example the address of the web
    /// app. They all see it, so it must not be an email address.
    pub fn new(contact: &str) -> Result<Self, Invalid> {
        Self::with(contact, TIME_LIMIT, roots(), true)
    }

    fn with(
        contact: &str,
        limit: Duration,
        roots: rustls::RootCertStore,
        https_only: bool,
    ) -> Result<Self, Invalid> {
        let url = Url::parse(contact).map_err(|_| Invalid::Contact)?;
        if url.scheme() != "https" || contact.contains('@') {
            return Err(Invalid::Contact);
        }
        let provider = Arc::new(tls_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("ring supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        let client = Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(https_only)
            // A redirect or a proxy setting could lead to an address that was not checked.
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(limit)
            .build()
            .expect("the settings are fixed");
        Ok(Self { client, contact: url.into() })
    }

    /// Sends one message. Needs a Tokio runtime with time and I/O. `ttl` is how long the
    /// service keeps the message for a device that is off.
    pub async fn send(
        &self,
        to: &Subscription,
        payload: &[u8],
        urgency: Urgency,
        ttl: Duration,
    ) -> Outcome {
        match host::check(&to.endpoint) {
            Ok(url) => self.send_to(url, to, payload, urgency, ttl).await,
            Err(invalid) => Outcome::Invalid(invalid),
        }
    }

    /// `url` is already checked. Tests come here with the address of a local server.
    async fn send_to(
        &self,
        url: Url,
        to: &Subscription,
        payload: &[u8],
        urgency: Urgency,
        ttl: Duration,
    ) -> Outcome {
        if payload.len() > MAX_PAYLOAD {
            return Outcome::TooLarge;
        }
        let origin = url.origin().ascii_serialization();
        let identity = vapid::header(&to.vapid_private, &origin, &self.contact, SystemTime::now());
        let sealed = encrypt::encrypt(&to.p256dh, &to.auth, payload);
        let (identity, body) = match (identity, sealed) {
            (Ok(identity), Ok(body)) => (identity, body),
            (Err(invalid), _) | (_, Err(invalid)) => return Outcome::Invalid(invalid),
        };
        let answer = self
            .client
            .post(url)
            .header(AUTHORIZATION, identity)
            .header(CONTENT_ENCODING, "aes128gcm")
            .header(CONTENT_TYPE, "application/octet-stream")
            .header("urgency", urgency.as_str())
            .header("ttl", ttl.as_secs())
            .body(body)
            .send()
            .await;
        let Ok(mut answer) = answer else { return Outcome::TryLater { after: None } };
        match answer.status() {
            status if status.is_success() => Outcome::Accepted,
            StatusCode::NOT_FOUND | StatusCode::GONE => Outcome::Gone,
            StatusCode::PAYLOAD_TOO_LARGE => Outcome::TooLarge,
            status if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() => {
                Outcome::TryLater { after: delay(answer.headers(), SystemTime::now()) }
            }
            status => {
                Outcome::Refused { status: status.as_u16(), reason: reason(&mut answer).await }
            }
        }
    }
}

/// The one that iroh uses in the same program. rustls marks it as deprecated because it has no
/// post-quantum key exchange; what we send is sealed before it gets here.
#[expect(deprecated)]
fn tls_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn roots() -> rustls::RootCertStore {
    webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect()
}

/// `Retry-After` is a number of seconds or a date.
fn delay(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    let delay = match value.parse() {
        Ok(seconds) => Duration::from_secs(seconds),
        Err(_) => {
            httpdate::parse_http_date(value).ok()?.duration_since(now).unwrap_or(Duration::ZERO)
        }
    };
    Some(delay.min(MAX_DELAY))
}

/// The start of the answer, made safe for a log.
async fn reason(answer: &mut reqwest::Response) -> String {
    let mut bytes = Vec::new();
    while bytes.len() < MAX_REASON {
        match answer.chunk().await {
            Ok(Some(chunk)) => bytes.extend_from_slice(&chunk[..chunk.len().min(MAX_REASON)]),
            _ => break,
        }
    }
    bytes.truncate(MAX_REASON);
    String::from_utf8_lossy(&bytes).replace(char::is_control, " ").trim().to_owned()
}
