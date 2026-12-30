use std::fmt;

use data_encoding::BASE64URL_NOPAD;
use loft_data::PersonId;
use serde::{Deserialize, Serialize};

use crate::Mailbox;

/// A link that someone opened or pasted. The secret part stands after `#`, so browsers do not
/// send it to the web server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Invite(InviteLink),
    Attic(AtticLink),
    Device(DeviceLink),
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteLink {
    /// The invited person's app accepts an answer only from this person.
    pub from: PersonId,
    /// The connection key of the device that made the link. It holds a mailbox for the invite.
    pub at: [u8; 32],
    /// An attic that holds a second mailbox, for when the two are not online together.
    pub attic: Option<[u8; 32]>,
    pub secret: [u8; 32],
}

/// Where a new device finds the others of the same person. It proves nothing: the new device
/// still needs the 24 words.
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
            ("i", [from, at, attic @ .., secret]) if attic.len() < 2 => {
                Some(Self::Invite(InviteLink {
                    from: PersonId(*from),
                    at: *at,
                    attic: attic.first().copied(),
                    secret: *secret,
                }))
            }
            ("d", [at, attics @ ..]) if attics.len() < 10 => {
                Some(Self::Device(DeviceLink { at: *at, attics: attics.to_vec() }))
            }
            ("a", [attic, secret]) => {
                Some(Self::Attic(AtticLink { attic: *attic, secret: *secret }))
            }
            _ => None,
        }
    }

    /// `site` is the web address without a slash at the end.
    pub fn to_url(&self, site: &str) -> String {
        let (kind, bytes) = match self {
            Self::Invite(l) => {
                let mut parts = vec![l.from.0, l.at];
                parts.extend(l.attic);
                parts.push(l.secret);
                ('i', parts.concat())
            }
            Self::Device(l) => ('d', [[l.at].as_slice(), &l.attics].concat().concat()),
            Self::Attic(l) => ('a', [l.attic, l.secret].concat()),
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
        let invite = |attic| {
            Link::Invite(InviteLink {
                from: PersonId([1; 32]),
                at: [4; 32],
                attic,
                secret: [3; 32],
            })
        };
        let device = |attics| Link::Device(DeviceLink { at: [4; 32], attics });
        let attic = Link::Attic(AtticLink { attic: [2; 32], secret: [3; 32] });
        for link in
            [invite(None), invite(Some([2; 32])), attic, device(vec![]), device(vec![[2; 32]])]
        {
            let url = link.to_url("https://example.com");
            assert_eq!(Link::parse(&format!(" {url}\n")), Some(link));
            assert_eq!(Link::parse(&url[..url.len() - 2]), None);
        }
        assert_eq!(Link::parse("https://example.com/#x=AAAA"), None);
        assert_eq!(Link::parse("hello"), None);
    }
}
