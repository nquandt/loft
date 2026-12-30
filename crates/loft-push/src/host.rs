use reqwest::Url;

use crate::Invalid;

/// Endpoints come from other people. Without this list, somebody could make the attic send
/// requests to addresses inside its own network.
const HOSTS: &[&str] =
    &["web.push.apple.com", "fcm.googleapis.com", "updates.push.services.mozilla.com"];
/// Microsoft has a host for each region.
const MICROSOFT: &str = ".notify.windows.com";
const MAX_LENGTH: usize = 2048;

/// Returns the parsed address, so that the request goes to exactly what was checked.
pub(crate) fn check(endpoint: &str) -> Result<Url, Invalid> {
    if endpoint.len() > MAX_LENGTH {
        return Err(Invalid::Endpoint);
    }
    let url = Url::parse(endpoint).map_err(|_| Invalid::Endpoint)?;
    let host = url.host_str().ok_or(Invalid::Endpoint)?;
    let known = HOSTS.contains(&host) || host.ends_with(MICROSOFT);
    let plain = url.username().is_empty() && url.password().is_none() && url.port().is_none();
    if url.scheme() == "https" && known && plain { Ok(url) } else { Err(Invalid::Endpoint) }
}
