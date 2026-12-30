use std::collections::{BTreeMap, BTreeSet, HashMap};

use loft_data::{DeviceId, FileId};

/// Which chunk to ask of whom next. The receiver sets the pace: a few chunks are on their way at a
/// time, fewer on a slow line, so that a text never waits long behind them.
#[derive(Debug, Default)]
pub struct Pulls {
    files: BTreeMap<FileId, Pull>,
    paces: HashMap<DeviceId, Pace>,
    started: u64,
}

#[derive(Debug)]
struct Pull {
    /// The first that was started comes first.
    order: u64,
    missing: BTreeSet<u32>,
    asked: BTreeMap<u32, (DeviceId, u64)>,
    /// Devices that could not help, and until when they are left alone.
    avoid: HashMap<DeviceId, u64>,
}

#[derive(Debug)]
struct Pace {
    window: usize,
    asked: usize,
    /// When something came last, or was asked for after a pause.
    heard: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ask {
    pub from: DeviceId,
    pub file: FileId,
    pub chunk: u32,
}

const MAX_WINDOW: usize = 4;
const FAST_MS: u64 = 400;
const SLOW_MS: u64 = 1500;
/// A device that sends nothing for this long is asked no more for a while. An old version of loft
/// never answers.
const SILENT_MS: u64 = 20_000;
const AVOID_MS: u64 = 30_000;

impl Pulls {
    /// Starts to fetch these chunks of a file. Does nothing if it is being fetched.
    pub fn start(&mut self, file: FileId, missing: impl IntoIterator<Item = u32>) {
        self.started += 1;
        let order = self.started;
        self.files.entry(file).or_insert_with(|| Pull {
            order,
            missing: missing.into_iter().collect(),
            asked: BTreeMap::new(),
            avoid: HashMap::new(),
        });
    }

    pub fn stop(&mut self, file: FileId) {
        if let Some(pull) = self.files.remove(&file) {
            for (device, _) in pull.asked.into_values() {
                self.answered(device);
            }
        }
    }

    pub fn contains(&self, file: FileId) -> bool {
        self.files.contains_key(&file)
    }

    pub fn files(&self) -> impl Iterator<Item = FileId> + '_ {
        self.files.keys().copied()
    }

    /// Whether something is on its way.
    pub fn is_moving(&self, file: FileId) -> bool {
        self.files.get(&file).is_some_and(|pull| !pull.asked.is_empty())
    }

    /// Whether this chunk is wanted, also when it comes late.
    pub fn wants(&self, file: FileId, chunk: u32) -> bool {
        self.files
            .get(&file)
            .is_some_and(|pull| pull.missing.contains(&chunk) || pull.asked.contains_key(&chunk))
    }

    fn answered(&mut self, device: DeviceId) {
        if let Some(pace) = self.paces.get_mut(&device) {
            pace.asked = pace.asked.saturating_sub(1);
        }
    }

    /// A good chunk came. Returns whether it was the last one; then the file is done here.
    pub fn arrived(&mut self, from: DeviceId, file: FileId, chunk: u32, now: u64) -> bool {
        let Some(pull) = self.files.get_mut(&file) else { return false };
        pull.missing.remove(&chunk);
        let asked = pull.asked.remove(&chunk);
        let done = pull.missing.is_empty() && pull.asked.is_empty();
        if let Some((device, since)) = asked {
            self.answered(device);
            if device == from
                && let Some(pace) = self.paces.get_mut(&from)
            {
                pace.heard = now;
                match now.saturating_sub(since) {
                    ..=FAST_MS => pace.window = (pace.window + 1).min(MAX_WINDOW),
                    SLOW_MS.. => pace.window = (pace.window - 1).max(1),
                    _ => {}
                }
            }
        }
        if done {
            self.files.remove(&file);
        }
        done
    }

    /// The device cannot help with this file before `until`.
    pub fn refused(&mut self, from: DeviceId, file: FileId, until: u64) {
        self.avoid(from, file, until);
    }

    /// The device sent something wrong.
    pub fn broke(&mut self, from: DeviceId, file: FileId) {
        self.avoid(from, file, u64::MAX);
    }

    /// A stored chunk was lost again, for example because the disk is full.
    pub fn lost(&mut self, file: FileId, chunk: u32) {
        if let Some(pull) = self.files.get_mut(&file) {
            pull.missing.insert(chunk);
        }
    }

    fn avoid(&mut self, device: DeviceId, file: FileId, until: u64) {
        let Some(pull) = self.files.get_mut(&file) else { return };
        let old = pull.avoid.entry(device).or_default();
        *old = until.max(*old);
        let back: Vec<_> =
            pull.asked.iter().filter(|(_, (d, _))| *d == device).map(|(c, _)| *c).collect();
        for chunk in &back {
            pull.asked.remove(chunk);
            pull.missing.insert(*chunk);
        }
        for _ in back {
            self.answered(device);
        }
    }

    /// The device says that it has the file.
    pub fn offered(&mut self, from: DeviceId, file: FileId) {
        if let Some(pull) = self.files.get_mut(&file) {
            pull.avoid.retain(|device, until| *device != from || *until == u64::MAX);
        }
    }

    /// What was asked of this device does not come any more. When it is back, it is asked again.
    pub fn disconnected(&mut self, device: DeviceId) {
        for file in self.files().collect::<Vec<_>>() {
            self.avoid(device, file, 0);
            self.offered(device, file);
        }
        self.paces.remove(&device);
    }

    /// What to ask now. `sources` names the devices that may have a file, the best one first.
    pub fn next(&mut self, now: u64, sources: impl Fn(FileId) -> Vec<DeviceId>) -> Vec<Ask> {
        let silent = |pace: &Pace| pace.asked > 0 && now.saturating_sub(pace.heard) > SILENT_MS;
        let silent: Vec<_> =
            self.paces.iter().filter(|(_, p)| silent(p)).map(|(device, _)| *device).collect();
        for device in silent {
            for file in self.asked_of(device) {
                self.refused(device, file, now + AVOID_MS);
            }
            if let Some(pace) = self.paces.get_mut(&device) {
                pace.window = 1;
            }
        }
        let mut order: Vec<_> = self.files.iter().map(|(file, pull)| (pull.order, *file)).collect();
        order.sort_unstable();
        let mut asks = Vec::new();
        for (_, file) in order {
            let Some(pull) = self.files.get_mut(&file).filter(|p| !p.missing.is_empty()) else {
                continue;
            };
            for from in sources(file) {
                if pull.avoid.get(&from).is_some_and(|until| *until > now) {
                    continue;
                }
                let pace =
                    self.paces.entry(from).or_insert(Pace { window: 1, asked: 0, heard: now });
                while pace.asked < pace.window
                    && let Some(chunk) = pull.missing.pop_first()
                {
                    if pace.asked == 0 {
                        pace.heard = now;
                    }
                    pace.asked += 1;
                    pull.asked.insert(chunk, (from, now));
                    asks.push(Ask { from, file, chunk });
                }
            }
        }
        asks
    }

    fn asked_of(&self, device: DeviceId) -> Vec<FileId> {
        let asked = |pull: &Pull| pull.asked.values().any(|(d, _)| *d == device);
        self.files.iter().filter(|(_, pull)| asked(pull)).map(|(file, _)| *file).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: DeviceId = DeviceId([1; 32]);
    const B: DeviceId = DeviceId([2; 32]);
    const F: FileId = FileId([3; 32]);
    const G: FileId = FileId([4; 32]);

    fn chunks(asks: &[Ask]) -> Vec<(DeviceId, u32)> {
        asks.iter().map(|ask| (ask.from, ask.chunk)).collect()
    }

    #[test]
    fn a_fast_line_carries_more_at_a_time_and_a_slow_one_less() {
        let mut pulls = Pulls::default();
        pulls.start(F, 0..20);
        let mut now = 0;
        let mut way = pulls.next(now, |_| vec![A]);
        assert_eq!(chunks(&way), [(A, 0)]);
        for _ in 0..8 {
            now += 50;
            let ask = way.remove(0);
            assert!(!pulls.arrived(A, F, ask.chunk, now));
            way.extend(pulls.next(now, |_| vec![A]));
        }
        assert_eq!(way.len(), MAX_WINDOW);
        for _ in 0..6 {
            now += 9000;
            let ask = way.remove(0);
            pulls.arrived(A, F, ask.chunk, now);
            way.extend(pulls.next(now, |_| vec![A]));
        }
        assert_eq!(way.len(), 1);
    }

    #[test]
    fn two_files_share_one_line_in_order() {
        let mut pulls = Pulls::default();
        pulls.start(G, 0..1);
        pulls.start(F, 0..1);
        let first = pulls.next(0, |_| vec![A]);
        assert_eq!((first.len(), first[0].file), (1, G));
        assert!(pulls.arrived(A, G, 0, 1000));
        assert!(!pulls.contains(G) && pulls.next(1000, |_| vec![A])[0].file == F);
    }

    #[test]
    fn a_device_that_cannot_help_is_left_alone_for_a_while() {
        let mut pulls = Pulls::default();
        pulls.start(F, 0..1);
        assert_eq!(chunks(&pulls.next(0, |_| vec![A, B])), [(A, 0)]);
        pulls.refused(A, F, AVOID_MS);
        assert_eq!(chunks(&pulls.next(1, |_| vec![A, B])), [(B, 0)]);
        // B is an old version and says nothing.
        assert_eq!(pulls.next(SILENT_MS, |_| vec![A, B]), []);
        assert_eq!(pulls.next(SILENT_MS + 2, |_| vec![A, B]), []);
        assert_eq!(chunks(&pulls.next(AVOID_MS, |_| vec![A, B])), [(A, 0)]);
        pulls.refused(A, F, 2 * AVOID_MS);
        pulls.offered(A, F);
        assert_eq!(chunks(&pulls.next(AVOID_MS, |_| vec![A, B])), [(A, 0)]);
        pulls.broke(A, F);
        pulls.offered(A, F);
        assert_eq!(pulls.next(AVOID_MS, |_| vec![A]), []);
    }

    #[test]
    fn a_lost_connection_gives_its_chunks_back() {
        let mut pulls = Pulls::default();
        pulls.start(F, 3..5);
        assert_eq!(chunks(&pulls.next(0, |_| vec![A])), [(A, 3)]);
        pulls.disconnected(A);
        assert!(!pulls.is_moving(F) && pulls.wants(F, 3) && !pulls.wants(F, 2));
        assert_eq!(chunks(&pulls.next(1, |_| vec![B, A])), [(B, 3), (A, 4)]);
        // It came after all, from the other side.
        assert!(!pulls.arrived(A, F, 3, 2));
        assert!(pulls.arrived(A, F, 4, 2));
    }
}
