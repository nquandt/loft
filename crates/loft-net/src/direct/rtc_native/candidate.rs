//! ICE candidates in the form of the browsers. Those of the peer are not trusted: each one is an
//! address to which this computer sends packets.

use std::{net::IpAddr, time::Duration};

use str0m::{Candidate, CandidateKind};
use tokio::{net::lookup_host, time::timeout};

/// The system asks the local network, and gets an answer at once or never.
const RESOLVE: Duration = Duration::from_secs(3);
/// Of one name.
const MAX_ADDRESSES: usize = 4;

pub enum Remote {
    Address(Candidate),
    Name(Name),
}

/// A browser hides the addresses of its own network behind names that only the devices there can
/// resolve. Usually it reaches this side first, and then the name is not needed. A firewall that
/// lets nobody in needs a packet that goes out to the browser first.
pub struct Name {
    host: String,
    port: u16,
    text: String,
}

pub fn from_json(json: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    Some(value.get("candidate")?.as_str()?.to_owned())
}

pub fn to_json(candidate: &Candidate) -> String {
    // There is one media line, and a browser takes its place in the list for its name.
    serde_json::json!({ "candidate": candidate.to_sdp_string(), "sdpMLineIndex": 0 }).to_string()
}

pub fn read(text: &str) -> Option<Remote> {
    // foundation, component, protocol, priority, address, port, ...
    let fields: Vec<&str> = text.split_ascii_whitespace().collect();
    if text.len() > 512 || !fields.get(2)?.eq_ignore_ascii_case("udp") {
        return None;
    }
    let host = *fields.get(4)?;
    if host.parse::<IpAddr>().is_ok() {
        return usable(text).map(Remote::Address);
    }
    // Only names of this form, so that the peer cannot make this computer ask for others.
    let id = host.strip_suffix(".local")?;
    let random = id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
    let port = fields.get(5)?.parse().ok()?;
    random.then(|| Remote::Name(Name { host: host.into(), port, text: text.into() }))
}

fn usable(text: &str) -> Option<Candidate> {
    let candidate = Candidate::from_sdp_string(text).ok()?;
    let ip = candidate.addr().ip();
    let here = ip.is_loopback() || ip.is_unspecified();
    let many = ip.is_multicast() || ip == IpAddr::from([255; 4]);
    // There is no TURN: a relay of the peer would not be a direct path.
    (!here && !many && candidate.kind() != CandidateKind::Relayed).then_some(candidate)
}

impl Name {
    pub async fn resolve(self) -> Vec<Candidate> {
        let found = timeout(RESOLVE, lookup_host((self.host.as_str(), self.port))).await;
        let Ok(Ok(found)) = found else { return Vec::new() };
        found
            .take(MAX_ADDRESSES)
            .filter_map(|address| usable(&self.text.replace(&self.host, &address.ip().to_string())))
            .collect()
    }
}
