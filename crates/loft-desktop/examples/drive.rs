//! The client of the desktop program without its window, for tests from outside: it takes orders
//! as lines and prints each snapshot as one line.
//!   cargo run -p loft-desktop --example drive -- FOLDER RELAY
//!
//! `person NAME`, `saved`, `invite`, `open LINK`, `match`, `say TEXT`, `file PATH`, `get NAME`,
//! `save NAME PATH`, `quit`. All of them mean the first conversation.

#[path = "../src/client.rs"]
mod client;

use std::{io::BufRead, path::Path, sync::Arc};

use loft_client::{
    Bytes, Command, Content, Conversation, Handle, InviteState, MessageId, NewFile, SendingId,
};

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let mut arguments = std::env::args().skip(1);
    let folder = arguments.next().expect("a folder for the data");
    let (handle, mut running, _) =
        client::start(Some(folder.into()), arguments.next()).expect("the client starts");
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let mut shown = handle.clone();
    runtime.spawn(async move {
        while let Some(snapshot) = shown.changed().await {
            println!("{snapshot:?}");
        }
    });
    let mut files = 0;
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("a line");
        let (order, rest) = line.split_once(' ').unwrap_or((&line, ""));
        if order == "quit" {
            break;
        }
        files += 1;
        obey(&handle, &runtime, order, rest, files);
    }
    drop(handle);
    running.end();
}

fn obey(handle: &Handle, runtime: &tokio::runtime::Runtime, order: &str, rest: &str, number: u64) {
    let snapshot = handle.snapshot();
    let talk = || snapshot.conversations.first().expect("a conversation");
    match order {
        "person" => {
            handle.send(Command::CreatePerson { name: rest.into(), device_label: "Test".into() })
        }
        "saved" => handle.send(Command::WordsSaved),
        "invite" => handle.send(Command::Invite),
        "open" => handle.send(Command::OpenLink(rest.into())),
        "match" => {
            let asks = |state: &InviteState| matches!(state, InviteState::Compare { .. });
            let invite = snapshot.invites.iter().find(|i| asks(&i.state)).expect("words").id;
            handle.send(Command::WordsMatch { invite, matches: true });
        }
        "say" => {
            handle.send(Command::Send { conversation: talk().id, text: rest.into() });
        }
        "file" => {
            let all = std::fs::read(rest).expect("the file");
            let (parts, bytes) = Bytes::channel();
            let file = NewFile {
                id: SendingId(number),
                name: Path::new(rest).file_name().unwrap().to_string_lossy().into(),
                kind: "application/octet-stream".into(),
                size: all.len() as u64,
                picture: None,
                bytes,
            };
            handle.send(Command::SendFiles { conversation: talk().id, files: vec![file] });
            runtime.spawn(async move {
                for part in all.chunks(256 * 1024) {
                    parts.send(part.to_vec()).await.ok();
                }
            });
        }
        "get" => {
            let message = find(talk(), rest);
            handle.send(Command::GetFile { conversation: talk().id, message });
        }
        "save" => {
            let (name, path) = rest.split_once(' ').expect("a name and a path");
            let mut bytes = handle.read_file(talk().id, find(talk(), name));
            let path = path.to_owned();
            runtime.spawn(async move {
                let mut all = Vec::new();
                while let Some(part) = bytes.recv().await {
                    all.extend(part);
                }
                // A whole file or none, for a test that waits for it.
                std::fs::write(format!("{path}.part"), all).unwrap();
                std::fs::rename(format!("{path}.part"), path).unwrap();
            });
        }
        _ => eprintln!("drive does not know {order}"),
    }
}

fn find(talk: &Arc<Conversation>, name: &str) -> MessageId {
    let is_it = |content: &Content| matches!(content, Content::File(file) if file.name == name);
    talk.messages.iter().find(|m| is_it(&m.content)).expect("a file with this name").id
}
