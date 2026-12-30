use std::fmt;

use data_encoding::BASE64URL_NOPAD;
use loft_data::PersonId;
use serde::{Deserialize, Serialize};

use crate::{AddLink, Mailbox, Shows};

/// A link that someone opened or pasted. The secret part stands after `#`, so browsers do not
/// send it to the web server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Invite(InviteLink),
    Attic(AtticLink),
    Device(DeviceLink),
    Add(AddLink),
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteLink {
    /// The invited person's app accepts an answer only from this person.
    pub from: PersonId,
    /// The connection key of the device that made the link. It holds the mailbox of the invite, so
    /// both people must be online at the same time. The inviter has to say yes anyway.
    pub at: [u8; 32],
    pub secret: [u8; 32],
}

/// Where a new device with the 24 words finds the others of the same person. It proves nothing.
/// Without the words a new device uses an `AddLink`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceLink {
    pub at: [u8; 32],
    pub attics: Vec<[u8; 32]>,
}

/// Makes the first person who opens it the owner of an attic.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtticLink {
    pub attic: [u8; 32],
    pub secret: [u8; 32],
}

impl Link {
    /// Finds the link in `text`, whatever the web address before `#` is.
    pub fn parse(text: &str) -> Option<Self> {
        let (_, part) = text.trim().rsplit_once('#')?;
        let (kind, data) = part.split_once('=')?;
        let bytes = BASE64URL_NOPAD.decode(data.as_bytes()).ok()?;
        let (parts, []) = bytes.as_chunks::<32>() else { return None };
        match (kind, parts) {
            ("i", [from, at, secret]) => {
                Some(Self::Invite(InviteLink { from: PersonId(*from), at: *at, secret: *secret }))
            }
            ("d", [at, attics @ ..]) if attics.len() < 10 => {
                Some(Self::Device(DeviceLink { at: *at, attics: attics.to_vec() }))
            }
            ("a", [attic, secret]) => {
                Some(Self::Attic(AtticLink { attic: *attic, secret: *secret }))
            }
            // Named after the device that shows it.
            ("n" | "o", [at, secret]) => {
                let shows = if kind == "n" { Shows::New } else { Shows::Old };
                Some(Self::Add(AddLink { shows, at: *at, secret: *secret }))
            }
            _ => None,
        }
    }

    /// `site` is the web address without a slash at the end.
    pub fn to_url(&self, site: &str) -> String {
        let (kind, bytes) = match self {
            Self::Invite(l) => ('i', [l.from.0, l.at, l.secret].concat()),
            Self::Device(l) => ('d', [[l.at].as_slice(), &l.attics].concat().concat()),
            Self::Attic(l) => ('a', [l.attic, l.secret].concat()),
            Self::Add(l) => {
                (if l.shows == Shows::New { 'n' } else { 'o' }, [l.at, l.secret].concat())
            }
        };
        format!("{site}/#{kind}={}", BASE64URL_NOPAD.encode(&bytes))
    }
}

impl InviteLink {
    pub fn mailbox(&self) -> Mailbox {
        Mailbox::from_secret("loft/1 invite mailbox", &self.secret)
    }
}

impl fmt::Debug for InviteLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "InviteLink(from {:?})", self.from)
    }
}

impl fmt::Debug for AtticLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AtticLink(hidden)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_survive_a_round_trip_and_nothing_else_parses() {
        let invite =
            Link::Invite(InviteLink { from: PersonId([1; 32]), at: [4; 32], secret: [3; 32] });
        let device = |attics| Link::Device(DeviceLink { at: [4; 32], attics });
        let attic = Link::Attic(AtticLink { attic: [2; 32], secret: [3; 32] });
        let add = |shows| Link::Add(AddLink { shows, at: [4; 32], secret: [3; 32] });
        let adds = [add(Shows::New), add(Shows::Old)];
        for link in [invite, attic, device(vec![]), device(vec![[2; 32]])].into_iter().chain(adds) {
            let url = link.to_url("https://example.com");
            assert_eq!(Link::parse(&format!(" {url}\n")), Some(link));
            assert_eq!(Link::parse(&url[..url.len() - 2]), None);
        }
        assert_eq!(Link::parse("https://example.com/#x=AAAA"), None);
        assert_eq!(Link::parse("hello"), None);
    }
}
