//! Clients and one attic, joined by a simulated network and simulated disks.

use std::collections::{BTreeMap, VecDeque};

use loft_attic::{Attic, Push};
use loft_client::{CallEvent, Command, Config, Conversation, Core, InviteState, Snapshot, Stage};
use loft_data::DeviceId;
use loft_net::{Message, Peer};

type Disk = BTreeMap<Vec<u8>, Vec<u8>>;

pub struct Client {
    pub core: Core,
    pub disk: Disk,
    pub on: bool,
}

pub struct World {
    pub clients: Vec<Client>,
    pub attic: Attic,
    pub attic_disk: Disk,
    pub attic_on: bool,
    pub pushes: Vec<Push>,
    /// What the programs were told about calls.
    pub calls: Vec<(usize, CallEvent)>,
    pub now: u64,
    /// Whether clients may also connect to each other.
    pub direct: bool,
    pub links: Vec<(usize, usize)>,
    pub wire: VecDeque<(usize, usize, Message)>,
    pub sent: usize,
}

/// The index of the attic in `links` and `wire`.
pub const ATTIC: usize = usize::MAX;

fn config() -> Config {
    Config { site: "https://loft.example".into(), calls: true }
}

fn rows(disk: &Disk) -> Vec<(Vec<u8>, Vec<u8>)> {
    disk.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

fn store(disk: &mut Disk, puts: Vec<(Vec<u8>, Vec<u8>)>, deletes: Vec<Vec<u8>>) {
    disk.extend(puts);
    for key in deletes {
        disk.remove(&key);
    }
}

impl World {
    pub fn new(clients: usize) -> Self {
        let mut world = Self {
            clients: Vec::new(),
            attic: Attic::load(vec![]),
            attic_disk: Disk::new(),
            attic_on: true,
            pushes: vec![],
            calls: vec![],
            now: 1_000_000,
            direct: false,
            links: vec![],
            wire: VecDeque::new(),
            sent: 0,
        };
        for _ in 0..clients {
            world.add_client();
        }
        world
    }

    pub fn add_client(&mut self) -> usize {
        let core = Core::load(vec![], config(), self.now);
        self.clients.push(Client { core, disk: Disk::new(), on: true });
        self.clients.len() - 1
    }

    pub fn peer(&self, i: usize) -> Peer {
        let (device, secret) = if i == ATTIC {
            (self.attic.device_key().device(), self.attic.connection_secret())
        } else {
            let core = &self.clients[i].core;
            (core.device_key().device(), core.connection_secret())
        };
        Peer { device, connection_key: secret.public() }
    }

    fn index(&self, device: DeviceId) -> usize {
        (0..self.clients.len()).find(|i| self.peer(*i).device == device).unwrap_or(ATTIC)
    }

    /// Stores and sends what everyone wants to store and send.
    pub fn collect(&mut self) {
        for i in 0..self.clients.len() {
            // As in the real program: the picture is made first, because it can store something.
            self.clients[i].core.snapshot();
            let out = self.clients[i].core.take_effects();
            store(&mut self.clients[i].disk, out.puts, out.deletes);
            self.calls.extend(out.calls.into_iter().map(|event| (i, event)));
            for (to, message) in out.sends {
                let to = self.index(to);
                self.post(i, to, message);
            }
        }
        let out = self.attic.take_effects();
        store(&mut self.attic_disk, out.puts, out.deletes);
        self.pushes.extend(out.pushes);
        for (to, message) in out.sends {
            let to = self.index(to);
            self.post(ATTIC, to, message);
        }
    }

    fn post(&mut self, from: usize, to: usize, message: Message) {
        if self.links.contains(&(from.min(to), from.max(to))) {
            self.sent += 1;
            self.wire.push_back((from, to, message));
        }
    }

    pub fn connect(&mut self) {
        let mut wanted = Vec::new();
        for i in (0..self.clients.len()).filter(|i| self.clients[*i].on) {
            let keys = self.clients[i].core.wanted();
            if self.attic_on && keys.contains(&self.peer(ATTIC).connection_key) {
                wanted.push((i, ATTIC));
            }
            for j in
                (0..self.clients.len()).filter(|j| *j != i && self.direct && self.clients[*j].on)
            {
                if keys.contains(&self.peer(j).connection_key) {
                    wanted.push((i.min(j), i.max(j)));
                }
            }
        }
        for link in wanted {
            if self.links.contains(&link) {
                continue;
            }
            self.links.push(link);
            for (me, other) in [link, (link.1, link.0)] {
                let peer = self.peer(other);
                if me == ATTIC {
                    self.attic.connected(peer);
                } else {
                    self.clients[me].core.connected(peer, self.now);
                }
            }
        }
    }

    fn cut(&mut self, who: usize) {
        let (gone, stay) = self.links.drain(..).partition(|(a, b)| *a == who || *b == who);
        self.links = stay;
        self.wire.retain(|(a, b, _)| *a != who && *b != who);
        let gone: Vec<(usize, usize)> = gone;
        for (a, b) in gone {
            for (me, other) in [(a, b), (b, a)] {
                let device = self.peer(other).device;
                if me == ATTIC {
                    self.attic.disconnected(device);
                } else {
                    self.clients[me].core.disconnected(device);
                }
            }
        }
    }

    pub fn off(&mut self, i: usize) {
        self.cut(i);
        self.clients[i].on = false;
    }

    /// Starts again from what was on the disk.
    pub fn on(&mut self, i: usize) {
        self.cut(i);
        let disk = rows(&self.clients[i].disk);
        self.clients[i].core = Core::load(disk, config(), self.now);
        self.clients[i].on = true;
    }

    pub fn attic_off(&mut self) {
        self.cut(ATTIC);
        self.attic_on = false;
    }

    pub fn attic_on(&mut self) {
        self.cut(ATTIC);
        self.attic = Attic::load(rows(&self.attic_disk));
        self.attic_on = true;
    }

    /// Delivers messages until all is quiet. Panics if it never is.
    pub fn settle(&mut self) {
        for round in 0.. {
            assert!(round < 5000, "the network never becomes quiet");
            if !self.step() {
                break;
            }
        }
    }

    /// Delivers one message. `false` if there is none.
    pub fn step(&mut self) -> bool {
        self.connect();
        self.collect();
        let Some((from, to, message)) = self.wire.pop_front() else { return false };
        let device = self.peer(from).device;
        if to == ATTIC {
            self.attic.message(device, message, self.now);
        } else {
            self.clients[to].core.message(device, message, self.now);
        }
        true
    }

    pub fn run(&mut self, seconds: u64) {
        for _ in 0..seconds {
            self.settle();
            self.now += 1000;
            for client in self.clients.iter_mut().filter(|c| c.on) {
                client.core.tick(self.now);
            }
            if self.attic_on {
                self.attic.tick(self.now);
            }
        }
        self.settle();
    }

    pub fn tell(&mut self, i: usize, command: Command) {
        self.tell_only(i, command);
        self.settle();
    }

    /// Without waiting for the network.
    pub fn tell_only(&mut self, i: usize, command: Command) {
        self.now += 1;
        self.clients[i].core.command(command, self.now);
        self.collect();
    }

    pub fn see(&mut self, i: usize) -> Snapshot {
        self.clients[i].core.snapshot()
    }

    pub fn create(&mut self, i: usize, name: &str) -> String {
        self.tell(i, Command::CreatePerson { name: name.into(), device_label: "test".into() });
        let Stage::SaveWords(words) = self.see(i).stage else { panic!("no words") };
        self.tell(i, Command::WordsSaved);
        words.join(" ")
    }

    pub fn claim(&mut self, i: usize) {
        let link = self.attic.claim_link("https://loft.example").unwrap();
        self.tell(i, Command::OpenLink(link));
        self.run(1);
    }

    /// `i` invites `j`, and both say yes.
    /// Meeting needs both people online and connected.
    pub fn meet(&mut self, i: usize, j: usize) {
        let direct = std::mem::replace(&mut self.direct, true);
        self.introduce(i, j);
        self.set_direct(direct);
    }

    pub fn set_direct(&mut self, direct: bool) {
        self.direct = direct;
        if !direct {
            for i in 0..self.clients.len() {
                if self.links.iter().any(|(a, b)| *b != ATTIC && (*a == i || *b == i)) {
                    self.cut(i);
                }
            }
            self.settle();
        }
    }

    fn introduce(&mut self, i: usize, j: usize) {
        self.tell(i, Command::Invite);
        let link = self.see(i).invites.iter().find_map(|v| match &v.state {
            InviteState::Link(link) => Some(link.clone()),
            _ => None,
        });
        self.tell(j, Command::OpenLink(link.unwrap()));
        self.run(12);
        let invite = self.see(i).invites.last().cloned().unwrap();
        let InviteState::Compare { words, .. } = invite.state else { panic!("{:?}", invite.state) };
        let theirs = self.see(j).invites.last().cloned().unwrap().state;
        assert!(matches!(theirs, InviteState::Asked { words: Some(w), .. } if w == words));
        self.tell(i, Command::WordsMatch { invite: invite.id, matches: true });
        self.run(6);
    }

    /// Connects two clients directly, before they know each other.
    pub fn join(&mut self, i: usize, j: usize) {
        self.links.push((i, j));
        for (a, b) in [(i, j), (j, i)] {
            let peer = self.peer(b);
            self.clients[a].core.connected(peer, self.now);
        }
        self.settle();
    }

    pub fn talk(&mut self, i: usize) -> std::sync::Arc<Conversation> {
        let mut all = self.see(i).conversations;
        assert_eq!(all.len(), 1, "client {i}");
        all.remove(0)
    }

    pub fn say(&mut self, i: usize, text: &str) {
        let conversation = self.talk(i).id;
        self.tell(i, Command::Send { conversation, text: text.into() });
    }

    pub fn texts(&mut self, i: usize) -> Vec<String> {
        self.talk(i).messages.iter().map(|m| format!("{:?}", m.content)).collect()
    }
}
