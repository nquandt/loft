//! Next to the code, because only here can a request go to a local server.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, SystemTime};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use data_encoding::BASE64URL_NOPAD as BASE64;
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, VerifyingKey};
use p256::elliptic_curve::sec1::ToSec1Point;
use p256::{PublicKey, SecretKey};
use reqwest::Url;

use crate::encrypt::{derive, encrypt_with};
use crate::{Invalid, MAX_PAYLOAD, Outcome, Sender, Subscription, Urgency, host};

// RFC 8291, section 5 and appendix A.
const TEXT: &[u8] = b"When I grow up, I want to be a watermelon";
const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";
const BROWSER_PRIVATE: &str = "q1dXpw3UpT5VOmu_cf_v6ih07Aems3njxI-JWgLcM94";
const BROWSER_PUBLIC: &str =
    "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
const SENDER_PRIVATE: &str = "yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw";
const SALT: &str = "DGv6ra1nlYgDCS1FRnbzlw";
const BODY: &str = "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml\
                    mlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPT\
                    pK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN";

const CONTACT: &str = "https://chat.example/";
const DAY: Duration = Duration::from_secs(86400);

fn bytes<const N: usize>(text: &str) -> [u8; N] {
    BASE64.decode(text.as_bytes()).unwrap().try_into().unwrap()
}

fn subscription(endpoint: &str) -> Subscription {
    Subscription {
        endpoint: endpoint.into(),
        p256dh: bytes(BROWSER_PUBLIC),
        auth: bytes(AUTH),
        vapid_private: [9; 32],
    }
}

/// What the browser does, by the RFC.
fn decrypt(body: &[u8]) -> Vec<u8> {
    let (salt, rest) = body.split_at(16);
    let (record, rest) = rest.split_at(4);
    assert_eq!(record, 4096_u32.to_be_bytes());
    assert_eq!(rest[0], 65);
    let (sender, sealed) = rest[1..].split_at(65);
    let own = SecretKey::from_slice(&bytes::<32>(BROWSER_PRIVATE)).unwrap();
    let sender_key = PublicKey::from_sec1_bytes(sender).unwrap();
    let shared = p256::ecdh::diffie_hellman(own.to_nonzero_scalar(), sender_key.as_affine());
    let info = [b"WebPush: info\0", &bytes::<65>(BROWSER_PUBLIC)[..], sender].concat();
    let input = derive::<32>(&bytes::<16>(AUTH), shared.raw_secret_bytes(), &info);
    let key = derive::<16>(salt, &*input, b"Content-Encoding: aes128gcm\0");
    let nonce = derive::<12>(salt, &*input, b"Content-Encoding: nonce\0");
    let cipher = Aes128Gcm::new(&(*key).into());
    let mut text = cipher.decrypt(&Nonce::from(*nonce), sealed).unwrap();
    assert_eq!(text.pop(), Some(2));
    text
}

#[test]
fn matches_the_example_of_the_rfc() {
    let own = SecretKey::from_slice(&bytes::<32>(SENDER_PRIVATE)).unwrap();
    let body =
        encrypt_with(&bytes(BROWSER_PUBLIC), &bytes(AUTH), TEXT, &own, &bytes(SALT)).unwrap();
    assert_eq!(BASE64.encode(&body), BODY);
    assert_eq!(decrypt(&body), TEXT);
}

#[test]
fn accepts_only_known_push_services() {
    for good in [
        "https://web.push.apple.com/QOnA",
        "https://fcm.googleapis.com/fcm/send/a:b",
        "https://updates.push.services.mozilla.com/wpush/v2/x",
        "https://wns2-par02p.notify.windows.com/w/?token=x",
        "https://web.push.apple.com:443/x",
        "https://WEB.push.apple.com/x",
    ] {
        assert!(host::check(good).is_ok(), "{good}");
    }
    let long = format!("https://web.push.apple.com/{}", "a".repeat(3000));
    for bad in [
        "http://web.push.apple.com/x",
        "https://web.push.apple.com:8443/x",
        "https://web.push.apple.com./x",
        "https://user@web.push.apple.com/x",
        "https://web.push.apple.com@127.0.0.1/x",
        "https://127.0.0.1/web.push.apple.com",
        "https://127.0.0.1\\@web.push.apple.com/",
        "https://localhost/x",
        "https://[::1]/x",
        "https://web.push.apple.com.example.com/x",
        "https://evilfcm.googleapis.com/x",
        "https://a.web.push.apple.com/x",
        "https://notify.windows.com/x",
        "https://evilnotify.windows.com/x",
        "https://notify.windows.com.example.com/x",
        "file:///etc/passwd",
        "",
        &long,
    ] {
        assert_eq!(host::check(bad), Err(Invalid::Endpoint), "{bad}");
    }
}

#[test]
fn checks_keys_and_contact() {
    let good = subscription("https://web.push.apple.com/x");
    assert_eq!(good.check(), Ok(()));
    let mut bad = good.clone();
    bad.p256dh[64] ^= 1;
    assert_eq!(bad.check(), Err(Invalid::BrowserKey));
    let mut bad = good.clone();
    bad.vapid_private = [0; 32];
    assert_eq!(bad.check(), Err(Invalid::VapidKey));
    for contact in ["mailto:a@b.example", "http://a.example", "https://me@a.example", "a", ""] {
        assert_eq!(Sender::new(contact).err(), Some(Invalid::Contact), "{contact}");
    }
}

#[test]
fn debug_hides_the_secrets() {
    let shown = format!("{:?}", subscription("https://web.push.apple.com/secret-path"));
    assert_eq!(shown, "Subscription(web.push.apple.com, ..)");
}

/// A push service that gives the same answer to each request and passes the requests on.
struct Service {
    address: SocketAddr,
    requests: Receiver<Vec<u8>>,
}

impl Service {
    fn new(answer: impl Into<String>) -> Self {
        let answer = answer.into();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (send, requests) = channel();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let Some(request) = read_request(&mut stream) else { continue };
                if send.send(request).is_err() {
                    return;
                }
                // The client may hang up before it has read everything.
                let _ = stream.write_all(answer.as_bytes());
                if answer.is_empty() {
                    thread::sleep(Duration::from_secs(5));
                }
            }
        });
        Self { address, requests }
    }

    fn url(&self) -> Url {
        Url::parse(&format!("http://{}/push/x", self.address)).unwrap()
    }
}

fn read_request(stream: &mut impl Read) -> Option<Vec<u8>> {
    let mut request = Vec::new();
    let mut part = [0; 4096];
    loop {
        let count = stream.read(&mut part).ok().filter(|count| *count > 0)?;
        request.extend(&part[..count]);
        let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
        let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
        let length: usize = head.split("content-length: ").nth(1)?.lines().next()?.parse().unwrap();
        if request.len() >= end + 4 + length {
            return Some(request);
        }
    }
}

fn local_sender() -> Sender {
    Sender::with(CONTACT, Duration::from_millis(500), crate::roots(), false).unwrap()
}

async fn outcome(service: &Service) -> Outcome {
    let to = subscription("unused");
    local_sender().send_to(service.url(), &to, TEXT, Urgency::High, DAY).await
}

async fn outcome_of(answer: &str) -> Outcome {
    outcome(&Service::new(format!("HTTP/1.1 {answer}"))).await
}

#[tokio::test]
async fn sends_what_the_standards_ask_for() {
    let service = Service::new("HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n");
    assert_eq!(outcome(&service).await, Outcome::Accepted);
    let request = service.requests.recv().unwrap();
    let end = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = std::str::from_utf8(&request[..end]).unwrap();
    assert_eq!(decrypt(&request[end + 4..]), TEXT);
    assert!(head.starts_with("POST /push/x HTTP/1.1\r\n"));
    let header = |name: &str| {
        let line = head.lines().find_map(|line| line.strip_prefix(&format!("{name}: ")));
        line.unwrap_or_else(|| panic!("no {name}")).to_owned()
    };
    assert_eq!(header("ttl"), "86400");
    assert_eq!(header("urgency"), "high");
    assert_eq!(header("content-encoding"), "aes128gcm");

    let identity = header("authorization");
    let (token, key) = identity.strip_prefix("vapid t=").unwrap().split_once(", k=").unwrap();
    let expected = SecretKey::from_slice(&[9; 32]).unwrap().public_key().to_sec1_point(false);
    assert_eq!(BASE64.decode(key.as_bytes()).unwrap(), expected.as_bytes());
    let (signed, signature) = token.rsplit_once('.').unwrap();
    let signature = Signature::from_slice(&BASE64.decode(signature.as_bytes()).unwrap()).unwrap();
    let verifier = VerifyingKey::from_sec1_bytes(expected.as_bytes()).unwrap();
    verifier.verify(signed.as_bytes(), &signature).unwrap();
    let part = |index| -> serde_json::Value {
        let part = signed.split('.').nth(index).unwrap();
        serde_json::from_slice(&BASE64.decode(part.as_bytes()).unwrap()).unwrap()
    };
    assert_eq!(part(0)["alg"], "ES256");
    let claims = part(1);
    assert_eq!(claims["aud"], format!("http://{}", service.address));
    assert_eq!(claims["sub"], CONTACT);
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
    let life = claims["exp"].as_u64().unwrap() - now;
    assert!((60..86400).contains(&life), "{life}");
}

#[tokio::test]
async fn each_answer_has_its_outcome() {
    let later = |seconds| Outcome::TryLater { after: Some(Duration::from_secs(seconds)) };
    let empty = "content-length: 0\r\n\r\n";
    for (answer, expected) in [
        (format!("202 Accepted\r\n{empty}"), Outcome::Accepted),
        (format!("404 Not Found\r\n{empty}"), Outcome::Gone),
        (format!("410 Gone\r\n{empty}"), Outcome::Gone),
        (format!("413 Too Large\r\n{empty}"), Outcome::TooLarge),
        (format!("429 Slow\r\nretry-after: 120\r\n{empty}"), later(120)),
        (format!("503 Busy\r\nretry-after: 99999999999\r\n{empty}"), later(86400)),
        (format!("503 Busy\r\nretry-after: Sun, 06 Nov 1994 08:49:37 GMT\r\n{empty}"), later(0)),
        (format!("500 Broken\r\nretry-after: soon\r\n{empty}"), Outcome::TryLater { after: None }),
        (
            "403 Forbidden\r\ncontent-length: 17\r\n\r\n{\"BadJwtToken\"\r\n}".into(),
            Outcome::Refused { status: 403, reason: "{\"BadJwtToken\"  }".into() },
        ),
    ] {
        assert_eq!(outcome_of(&answer).await, expected, "{answer}");
    }
}

#[tokio::test]
async fn a_retry_date_becomes_a_delay() {
    let date = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(600));
    let answer = format!("503 Busy\r\nretry-after: {date}\r\ncontent-length: 0\r\n\r\n");
    let Outcome::TryLater { after: Some(after) } = outcome_of(&answer).await else { panic!() };
    assert!((590..=600).contains(&after.as_secs()), "{after:?}");
}

#[tokio::test]
async fn follows_no_redirect() {
    let inside = Service::new("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n");
    let answer = format!("307 Moved\r\nlocation: {}\r\ncontent-length: 0\r\n\r\n", inside.url());
    assert_eq!(outcome_of(&answer).await, Outcome::Refused { status: 307, reason: String::new() });
    assert!(inside.requests.try_recv().is_err());
}

#[tokio::test]
async fn limits_time_and_answer_size() {
    let start = std::time::Instant::now();
    assert_eq!(outcome_of("").await, Outcome::TryLater { after: None });
    let silent = Service::new("");
    assert_eq!(outcome(&silent).await, Outcome::TryLater { after: None });
    // The body never ends, and its rest never comes.
    let endless = format!("400 Bad\r\ncontent-length: 99999999\r\n\r\n{}", "x".repeat(100_000));
    let Outcome::Refused { status: 400, reason } = outcome_of(&endless).await else { panic!() };
    assert_eq!(reason, "x".repeat(512));
    assert!(start.elapsed() < Duration::from_secs(4));
}

#[tokio::test]
async fn an_unreachable_service_is_tried_later() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    drop(listener);
    let to = subscription("unused");
    let outcome = local_sender().send_to(url, &to, TEXT, Urgency::Low, DAY).await;
    assert_eq!(outcome, Outcome::TryLater { after: None });
}

#[tokio::test]
async fn what_cannot_be_sent_never_leaves() {
    let service = Service::new("HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n");
    let inside = subscription(service.url().as_str());
    let sender = Sender::new(CONTACT).unwrap();
    let result = sender.send(&inside, TEXT, Urgency::High, DAY).await;
    assert_eq!(result, Outcome::Invalid(Invalid::Endpoint));
    // Even past the host check, the real client refuses plain http.
    let result = sender.send_to(service.url(), &inside, TEXT, Urgency::High, DAY).await;
    assert_eq!(result, Outcome::TryLater { after: None });

    let send = async |size| {
        let payload = vec![1; size];
        local_sender().send_to(service.url(), &inside, &payload, Urgency::High, DAY).await
    };
    assert_eq!(send(MAX_PAYLOAD + 1).await, Outcome::TooLarge);
    assert!(service.requests.try_recv().is_err());
    assert_eq!(send(MAX_PAYLOAD).await, Outcome::Accepted);
    let request = service.requests.recv().unwrap();
    let end = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    assert!(request.len() - end - 4 <= 4096);
}

/// The TLS set-up works, and a server with an unknown certificate gets nothing.
#[tokio::test]
async fn tls_needs_a_trusted_certificate() {
    let made = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
    let certificate = made.cert.der().clone();
    let key = made.signing_key.serialize_der().try_into().unwrap();
    let provider = Arc::new(crate::tls_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.clone()], key)
        .unwrap();
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (send, requests) = channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let connection = rustls::ServerConnection::new(config.clone()).unwrap();
            let mut tls = rustls::StreamOwned::new(connection, stream.unwrap());
            let request = read_request(&mut tls);
            let _ = tls.write_all(b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n");
            let _ = tls.flush();
            let _ = send.send(request.is_some());
        }
    });
    let url = Url::parse(&format!("https://localhost:{port}/")).unwrap();
    let to = subscription("unused");

    let real = Sender::new(CONTACT).unwrap();
    let result = real.send_to(url.clone(), &to, TEXT, Urgency::High, DAY).await;
    assert_eq!(result, Outcome::TryLater { after: None });
    assert_eq!(requests.recv(), Ok(false));

    let mut roots = rustls::RootCertStore::empty();
    roots.add(certificate).unwrap();
    let trusting = Sender::with(CONTACT, Duration::from_secs(5), roots, true).unwrap();
    let result = trusting.send_to(url, &to, TEXT, Urgency::High, DAY).await;
    assert_eq!(result, Outcome::Accepted);
    assert_eq!(requests.recv(), Ok(true));
}
