use crate::PathKind;

pub const LIMIT_ON_PUBLIC_RELAY: u64 = 5_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    File,
    Video,
}

/// Decides if a transfer may start, or continue, on this path.
///
/// `own_relays` lists relays that the user or space hosts. They have no limit here.
pub fn allow(kind: Kind, size: u64, path: &PathKind, own_relays: &[String]) -> Result<(), String> {
    let PathKind::Relay(urls) = path else {
        return Ok(());
    };
    if !urls.is_empty() && urls.iter().all(|url| own_relays.contains(url)) {
        return Ok(());
    }
    match kind {
        Kind::Video => Err("video needs a direct path".into()),
        Kind::File if size > LIMIT_ON_PUBLIC_RELAY => {
            Err(format!("{size} bytes is over the relay limit"))
        }
        Kind::File => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_direct_or_own_path_lifts_the_limit() {
        let relay = PathKind::Relay(vec!["http://r/".into()]);
        let own = ["http://r/".to_string()];
        assert!(allow(Kind::File, 5_000_000, &relay, &[]).is_ok());
        assert!(allow(Kind::File, 5_000_001, &relay, &[]).is_err());
        assert!(allow(Kind::Video, 1, &relay, &[]).is_err());
        assert!(allow(Kind::Video, 1, &PathKind::Relay(vec![]), &own).is_err());
        assert!(allow(Kind::Video, 1, &relay, &own).is_ok());
        let mixed = PathKind::Relay(vec!["http://r/".into(), "https://public/".into()]);
        assert!(allow(Kind::Video, 1, &mixed, &own).is_err());
        assert!(allow(Kind::File, u64::MAX, &PathKind::WebRtc, &[]).is_ok());
    }
}
