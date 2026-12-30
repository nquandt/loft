//! Clients and one attic, joined by a simulated network and simulated disks.

use std::collections::{BTreeMap, VecDeque};

use loft_attic::{Attic, Push};
use loft_client::{
    Bytes, CallEvent, Command, Config, Content, Conversation, ConversationId, Core, File,
    InviteState, MessageId, NewFile, Picture, SendingId, Snapshot, Stage,
};
use loft_data::DeviceId;
use loft_files::chunk_key;
use loft_net::{Message, Peer, Route};
use loft_seal::FileKey;

type Disk = BTreeMap<Vec<u8>, Vec<u8>>;

pub struct Client {
    pub core: Core,
    pub disk: Disk,
    pub files: Disk,
    pub on: bool,
}

pub struct World {
    pub clients: Vec<Client>,
    pub attic: Attic,
    pub attic_disk: Disk,
    pub attic_files: Disk,
    pub attic_limit: u64,
    pub attic_on: bool,
    pub pushes: Vec<Push>,
    /// What the programs were told about calls.
    pub calls: Vec<(usize, CallEvent)>,
    pub now: u64,
    /// Whether clients may also connect to each other.
    pub direct: bool,
    /// The way between two clients that are connected.
    pub route: Route,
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
            attic_files: Disk::new(),
            attic_limit: 100_000_000,
            attic_on: true,
            pushes: vec![],
            calls: vec![],
            now: 1_000_000,
            direct: false,
            route: Route::Relay,
            links: vec![],
            wire: VecDeque::new(),
            sent: 0,
        };
        world.attic.load_files(&[], vec![], world.attic_limit);
        for _ in 0..clients {
            world.add_client();
        }
        world
    }

    pub fn add_client(&mut self) -> usize {
        let mut core = Core::load(vec![], config(), self.now);
        core.load_files(vec![], self.now);
        self.clients.push(Client { core, disk: Disk::new(), files: Disk::new(), on: true });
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
            store(&mut self.clients[i].files, out.file_puts, vec![]);
            store(&mut self.clients[i].disk, out.puts, out.deletes);
            self.calls.extend(out.calls.into_iter().map(|event| (i, event)));
            for (to, message) in out.sends {
                let to = self.index(to);
                self.post(i, to, message);
            }
            for send in out.file_sends {
                let key = chunk_key(send.file, send.chunk);
                let data = self.clients[i].files.get(&key).expect("a stored chunk").clone();
                let to = self.index(send.to);
                self.post(i, to, Message::FileChunk { file: send.file, chunk: send.chunk, data });
            }
            store(&mut self.clients[i].files, vec![], out.file_deletes);
        }
        let out = self.attic.take_effects();
        store(&mut self.attic_files, out.file_puts, vec![]);
        store(&mut self.attic_disk, out.puts, out.deletes);
        for send in out.file_sends {
            let (file, chunk) = (send.file, send.chunk);
            let data = self.attic_files.get(&chunk_key(file, chunk)).expect("a chunk").clone();
            let to = self.index(send.to);
            self.post(ATTIC, to, Message::FileChunk { file, chunk, data });
        }
        store(&mut self.attic_files, vec![], out.file_deletes);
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
            self.tell_routes();
        }
    }

    fn tell_routes(&mut self) {
        for i in 0..self.clients.len() {
            let way = |other| if other == ATTIC { Route::Direct } else { self.route };
            let routes = self.links.iter().filter_map(|(a, b)| match i {
                i if i == *a => Some((self.peer(*b).device, way(*b))),
                i if i == *b => Some((self.peer(*a).device, way(*a))),
                _ => None,
            });
            let routes = routes.collect();
            self.clients[i].core.routes(routes);
        }
    }

    pub fn set_route(&mut self, route: Route) {
        self.route = route;
        self.tell_routes();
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
        let keys = self.clients[i].files.keys().cloned().collect();
        self.clients[i].core.load_files(keys, self.now);
        self.clients[i].on = true;
    }

    pub fn attic_off(&mut self) {
        self.cut(ATTIC);
        self.attic_on = false;
    }

    pub fn attic_on(&mut self) {
        self.cut(ATTIC);
        self.attic = Attic::load(rows(&self.attic_disk));
        let keys = self.attic_files.keys().cloned().collect();
        self.attic.load_files(&rows(&self.attic_disk), keys, self.attic_limit);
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
            if a == ATTIC {
                self.attic.connected(peer);
            } else {
                self.clients[a].core.connected(peer, self.now);
            }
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

    /// Chooses a file, without reading it. Only the World knows its bytes.
    pub fn choose(&mut self, i: usize, id: u64, name: &str, picture: bool, size: usize) {
        let conversation = self.talk(i).id;
        self.choose_for(i, conversation, id, name, picture, size);
    }

    pub fn choose_for(
        &mut self,
        i: usize,
        conversation: ConversationId,
        id: u64,
        name: &str,
        picture: bool,
        size: usize,
    ) {
        let picture =
            picture.then(|| Picture { width: 40, height: 30, preview: vec![1, 2].into() });
        let kind = if picture.is_some() { "image/jpeg" } else { "application/pdf" };
        let file = NewFile {
            id: SendingId(id),
            name: name.into(),
            kind: kind.into(),
            size: size as u64,
            picture,
            bytes: Bytes::channel().1,
        };
        self.tell_only(i, Command::SendFiles { conversation, files: vec![file] });
    }

    /// One step of reading a chosen file. `false` when it is sent.
    pub fn read_on(&mut self, i: usize, bytes: &mut &[u8]) -> bool {
        self.now += 1;
        let core = &mut self.clients[i].core;
        let Some((id, busy)) = core.importing() else { return false };
        if busy || bytes.is_empty() {
            core.import(id, None, self.now);
        } else {
            let (part, rest) = bytes.split_at(bytes.len().min(100_000));
            core.import(id, Some(part), self.now);
            *bytes = rest;
        }
        self.collect();
        true
    }

    pub fn attach(&mut self, i: usize, name: &str, picture: bool, mut bytes: &[u8]) {
        self.choose(i, 1, name, picture, bytes.len());
        while self.read_on(i, &mut bytes) {}
    }

    /// The files in the conversation of `i`, with their messages.
    pub fn files(&mut self, i: usize) -> Vec<(MessageId, std::sync::Arc<File>)> {
        let talk = self.talk(i);
        let file = |m: &loft_client::Message| match &m.content {
            Content::File(file) => Some((m.id, file.clone())),
            _ => None,
        };
        talk.messages.iter().filter_map(file).collect()
    }

    /// The bytes of a whole file, as the interface would get them.
    pub fn bytes(&mut self, i: usize, message: MessageId) -> Option<Vec<u8>> {
        let conversation = self.talk(i).id;
        let client = &self.clients[i];
        let info = client.core.whole_file(conversation, message.0)?;
        let key = FileKey::new(&info.key);
        let mut all = Vec::new();
        for chunk in 0..info.chunks.len() as u32 {
            all.extend(key.open(chunk, client.files.get(&chunk_key(info.id(), chunk))?)?);
        }
        Some(all)
    }

    pub fn get(&mut self, i: usize, message: MessageId) {
        let conversation = self.talk(i).id;
        self.tell(i, Command::GetFile { conversation, message });
    }
}
