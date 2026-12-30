use std::time::Duration;

use iroh::endpoint::transports::{
    FourTuple, PathSelection, PathSelectionContext, PathSelectionData, PathSelector,
};

/// Do not change between IP paths for less than this.
const MIN_GAIN: Duration = Duration::from_millis(5);

/// Prefers IP, then WebRTC, and never *selects* a relay.
///
/// iroh 1.7 has no public way to add a custom path to a live connection. It does
/// two things that together give us one:
///
/// * With no selected path, a new dial goes to every known address, and all relay
///   paths still carry data as backups.
/// * A selected path is opened on every connection to the same peer.
///
/// So a short second connection over the data channel upgrades the main connection.
/// This works only while no relay path is selected. iroh issues 4565 and 4674 track
/// a real API.
#[derive(Debug)]
pub struct DirectFirst;

impl PathSelector for DirectFirst {
    fn select(&self, ctx: &PathSelectionContext<'_>) -> PathSelection {
        let rtt = |p: &PathSelectionData<'_>| p.stats().map_or(Duration::MAX, |s| s.rtt);
        let paths: Vec<_> = ctx.paths().filter(|p| p.stats().is_some()).collect();
        let best_ip = paths.iter().filter(|p| p.network_path().is_ip()).min_by_key(|p| rtt(p));
        let current_ip = paths
            .iter()
            .filter(|p| p.network_path().is_ip() && Some(p.network_path()) == ctx.current())
            .min_by_key(|p| rtt(p));

        let choice = match (best_ip, current_ip) {
            (Some(best), Some(current)) if rtt(best) + MIN_GAIN > rtt(current) => Some(current),
            (Some(best), _) => Some(best),
            (None, _) => {
                paths.iter().find(|p| matches!(p.network_path(), FourTuple::Custom { .. }))
            }
        };
        let mut selection = PathSelection::none();
        if let Some(path) = choice {
            selection.set(path);
        }
        selection
    }
}
