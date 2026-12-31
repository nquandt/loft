//! The same with real connections through a relay on this computer, and real files.

use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use loft_attic::Options;
use loft_client::{
    Bytes, Command, Config, Content, Delivery, FileState, Handle, InviteState, NewFile, Part,
    SendingId, Snapshot, Stage, channel,
};
use loft_net::Relays;
use loft_store::{KeySource, Store};
use tokio::task::JoinHandle;

struct App {
    handle: Handle,
    task: JoinHandle<Result<(), loft_client::Failure>>,
}

async fn relay() -> (Server, Relays) {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new((Ipv4Addr::LOCALHOST, 0)));
    let server = Server::spawn(config).await.unwrap();
    let url = format!("http://{}", server.http_addr().unwrap());
    (server, Relays::Custom(vec![url]))
}

fn store(folder: &Path, name: &str) -> impl Future<Output = loft_store::Result<Store>> + use<> {
    let key = if cfg!(unix) {
        KeySource::File(folder.join(format!("{name}.key")))
    } else {
        // A key file works on Unix only. The folder has a new name each time.
        KeySource::System {
            service: "loft-e2e".into(),
            account: folder.join(name).display().to_string(),
        }
    };
    Store::open(folder.join(name), key)
}

impl App {
    fn start(folder: &Path, name: &'static str, relays: &Relays) -> Self {
        let (handle, worker) = channel();
        let (folder, relays) = (folder.to_owned(), relays.clone());
        let config = Config { site: "https://loft.example".into(), calls: true };
        let task = tokio::spawn(async move {
            let open = |part| match part {
                Part::Log => store(&folder, name),
                Part::Files => store(&folder, &format!("{name}.files")),
            };
            loft_client::run(open, config, relays, worker).await
        });
        Self { handle, task }
    }

    async fn stop(self) {
        drop(self.handle);
        self.task.await.unwrap().unwrap();
    }

    async fn until<T>(&mut self, what: &str, find: impl Fn(&Snapshot) -> Option<T>) -> T {
        let search = async {
            loop {
                let now = self.handle.snapshot();
                if let Some(found) = find(&now) {
                    return found;
                }
                self.handle.changed().await.expect("the client runs");
            }
        };
        match tokio::time::timeout(Duration::from_secs(40), search).await {
            Ok(found) => found,
            Err(_) => panic!("no {what}: {:#?}", self.handle.snapshot()),
        }
    }

    async fn create(&mut self, name: &str) {
        self.until("welcome", |s| (s.stage == Stage::Welcome).then_some(())).await;
        self.handle.send(Command::CreatePerson { name: name.into(), device_label: "test".into() });
        self.until("words", |s| matches!(s.stage, Stage::SaveWords(_)).then_some(())).await;
        self.handle.send(Command::WordsSaved);
        self.until("ready", |s| (s.stage == Stage::Ready).then_some(())).await;
    }

    async fn say(&mut self, text: &str) {
        let conversation =
            self.until("conversation", |s| s.conversations.first().map(|c| c.id)).await;
        self.handle.send(Command::Send { conversation, text: text.into() });
    }

    async fn attach(&mut self, name: &str, bytes: &[u8]) {
        let conversation =
            self.until("conversation", |s| s.conversations.first().map(|c| c.id)).await;
        let (parts, stream) = Bytes::channel();
        let file = NewFile {
            id: SendingId(1),
            name: name.into(),
            kind: "application/pdf".into(),
            size: bytes.len() as u64,
            picture: None,
            bytes: stream,
        };
        self.handle.send(Command::SendFiles { conversation, files: vec![file] });
        for part in bytes.chunks(1_000_000) {
            parts.send(part.to_vec()).await.unwrap();
        }
    }

    /// Gets a file and reads it.
    async fn file(&mut self, name: &str) -> Vec<u8> {
        let find = |s: &Snapshot| {
            let talk = s.conversations.first()?;
            talk.messages.iter().find_map(|m| match &m.content {
                Content::File(file) if file.name == name => Some((talk.id, m.id, file.state)),
                _ => None,
            })
        };
        let (conversation, message, _) = self.until(name, find).await;
        self.handle.send(Command::GetFile { conversation, message });
        self.until("the file", |s| find(s).filter(|f| f.2 == FileState::Here)).await;
        let mut parts = self.handle.read_file(conversation, message);
        let mut all = Vec::new();
        while let Some(part) = parts.recv().await {
            all.extend(part);
        }
        all
    }

    async fn reads(&mut self, text: &str) {
        let wanted = Content::Text(text.into());
        self.until(text, |s| {
            s.conversations.first()?.messages.iter().any(|m| m.content == wanted).then_some(())
        })
        .await;
    }

    async fn sees_last(&mut self, delivery: Delivery) {
        self.until("delivery", |s| {
            (s.conversations.first()?.messages.last()?.delivery == Some(delivery)).then_some(())
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn over_the_network_with_files_and_restarts() {
    let (_server, relays) = relay().await;
    whole_life("local", relays).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "uses the public relays of iroh"]
async fn over_the_internet() {
    whole_life("public", Relays::Public).await;
}

async fn whole_life(name: &str, relays: Relays) {
    let folder = std::env::temp_dir().join(format!("loft-e2e-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();

    let (link, claim) = tokio::sync::oneshot::channel();
    let attic_files = Arc::new(store(&folder, "attic-files").await.unwrap());
    let options = Options {
        site: "https://loft.example".into(),
        relays: relays.clone(),
        files: Some((attic_files, 50_000_000)),
    };
    let attic_store = store(&folder, "attic").await.unwrap();
    let attic = tokio::spawn(loft_attic::run(attic_store, options, |attic| {
        link.send(attic.claim_link("https://loft.example").unwrap()).unwrap();
    }));

    let (mut kim, mut sam) =
        (App::start(&folder, "kim", &relays), App::start(&folder, "sam", &relays));
    kim.create("Kim").await;
    sam.create("Sam").await;
    kim.handle.send(Command::OpenLink(claim.await.unwrap()));
    kim.until("attic", |s| (s.attic == loft_client::Attic::Connected).then_some(())).await;
    kim.handle.send(Command::Invite);
    let link = kim
        .until("link", |s| match &s.invites.first()?.state {
            InviteState::Link(link) => Some(link.clone()),
            _ => None,
        })
        .await;
    sam.handle.send(Command::OpenLink(link));
    let (invite, words) = kim
        .until("words", |s| match s.invites.first() {
            Some(invite) => match &invite.state {
                InviteState::Compare { words, .. } => Some((invite.id, words.clone())),
                _ => None,
            },
            None => None,
        })
        .await;
    sam.until("same words", |s| match &s.invites.first()?.state {
        InviteState::Asked { words: Some(w), .. } => (*w == words).then_some(()),
        _ => None,
    })
    .await;
    kim.handle.send(Command::WordsMatch { invite, matches: true });

    kim.say("hello").await;
    sam.reads("hello").await;
    kim.sees_last(Delivery::Delivered).await;

    // Too large for a relay, so the two must have found a direct path.
    let large = vec![7; 12_000_000];
    kim.attach("large.pdf", &large).await;
    kim.say("while it goes").await;
    sam.reads("while it goes").await;
    let read = sam.file("large.pdf").await;
    assert!(read == large);

    // Sam is away. Kim writes and leaves. Sam returns and reads it.
    sam.stop().await;
    kim.say("read this later").await;
    kim.sees_last(Delivery::InAttic).await;
    let small = vec![9; 900_000];
    kim.attach("small.pdf", &small).await;
    // The attic has it when nothing is left to say about its way.
    kim.until("the file in the attic", |s| {
        s.conversations.first()?.messages.iter().find_map(|m| match &m.content {
            Content::File(file) if file.name == "small.pdf" => file.out.is_none().then_some(()),
            _ => None,
        })
    })
    .await;
    kim.stop().await;
    let mut sam = App::start(&folder, "sam", &relays);
    sam.reads("read this later").await;
    let read = sam.file("small.pdf").await;
    assert!(read == small);
    sam.say("I did").await;
    sam.sees_last(Delivery::InAttic).await;
    let mut kim = App::start(&folder, "kim", &relays);
    kim.reads("I did").await;
    sam.sees_last(Delivery::Delivered).await;
    let count = |s: Arc<Snapshot>| s.conversations[0].messages.len();
    assert_eq!((count(kim.handle.snapshot()), count(sam.handle.snapshot())), (6, 6));

    // Nothing readable is on any disk.
    for file in std::fs::read_dir(&folder).unwrap() {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        assert!(!bytes.windows(15).any(|w| w == b"read this later"));
    }
    kim.stop().await;
    sam.stop().await;
    attic.abort();
    let _ = std::fs::remove_dir_all(&folder);
}
