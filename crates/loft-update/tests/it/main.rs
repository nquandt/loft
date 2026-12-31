//! A small web server gives out releases, and a folder stands for an installed program.
#![cfg(unix)]

use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::PathBuf};

use ed25519_dalek::SigningKey;
use flate2::{Compression, write::GzEncoder};
use loft_update::{Archive, Error, Install, Ready, Release, Updater, target};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn program(version: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho loft {version}\n").into_bytes()
}

fn pack(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (path, content) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o755);
        // Not `set_path`, which refuses what an attacker would write.
        header.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
        header.set_cksum();
        tar.append(&header, *content).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

fn release(version: &str, archive: &[u8]) -> Release {
    let archive = Archive::of("loft-this.tar.gz".into(), archive);
    Release { version: version.parse().unwrap(), archives: BTreeMap::from([(target(), archive)]) }
}

async fn serve(files: Vec<(String, Vec<u8>)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/releases", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            let len = stream.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..len]).into_owned();
            let path = request.split(' ').nth(1).unwrap_or_default();
            let found = files.iter().find(|(name, _)| format!("/releases/{name}") == path);
            let (status, body) = found.map_or(("404 Not Found", &[][..]), |f| ("200 OK", &f.1));
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).await.ok();
            stream.write_all(body).await.ok();
        }
    });
    base
}

struct Installed {
    _folder: TempDir,
    file: PathBuf,
}

fn installed() -> Installed {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("loft");
    fs::write(&file, program("0.1.0")).unwrap();
    Installed { _folder: folder, file }
}

/// Offers `archive` as `version`, signed by `signer`, to a program 0.1.0 that trusts key 1.
async fn update(
    installed: &Installed,
    version: &str,
    archive: &[u8],
    described: &[u8],
    signer: &SigningKey,
) -> Result<Option<Ready>, Error> {
    let base = serve(vec![
        ("latest/download/release.json".into(), release(version, described).seal(signer)),
        (format!("download/v{version}/loft-this.tar.gz"), archive.to_vec()),
    ])
    .await;
    let public = key(1).verifying_key().to_bytes();
    let updater = Updater::new(&base, public, "0.1.0".parse().unwrap())?;
    let Some(release) = updater.look().await? else { return Ok(None) };
    updater.get(&release, &Install::of(&installed.file), |_| ()).await.map(Some)
}

#[tokio::test]
async fn a_newer_release_takes_the_place_of_the_program() {
    let old = installed();
    let archive = pack(&[("loft", &program("0.2.0"))]);
    let ready = update(&old, "0.2.0", &archive, &archive, &key(1)).await.unwrap().unwrap();
    assert_eq!(fs::read(&old.file).unwrap(), program("0.1.0"), "nothing changes before the yes");

    ready.install().unwrap();
    assert_eq!(fs::read(&old.file).unwrap(), program("0.2.0"));
    assert_ne!(fs::metadata(&old.file).unwrap().permissions().mode() & 0o100, 0);

    Install::of(&old.file).clean();
    let left = fs::read_dir(old.file.parent().unwrap()).unwrap().count();
    assert_eq!(left, 1, "only the program is left");
}

#[tokio::test]
async fn a_mac_app_is_replaced_as_a_whole() {
    let folder = tempfile::tempdir().unwrap();
    let app = folder.path().join("My loft.app");
    let file = app.join("Contents/MacOS/loft");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, program("0.1.0")).unwrap();
    fs::write(app.join("Contents/gone"), "").unwrap();
    let old = Installed { _folder: folder, file };

    let archive = pack(&[
        ("loft.app/Contents/MacOS/loft", &program("0.2.0")),
        ("loft.app/Contents/Info.plist", b"new"),
    ]);
    update(&old, "0.2.0", &archive, &archive, &key(1)).await.unwrap().unwrap().install().unwrap();
    assert_eq!(fs::read(&old.file).unwrap(), program("0.2.0"));
    assert!(app.join("Contents/Info.plist").exists() && !app.join("Contents/gone").exists());
}

#[tokio::test]
async fn the_same_and_older_versions_are_no_update() {
    let archive = pack(&[("loft", &program("0.1.0"))]);
    for version in ["0.1.0", "0.0.9", "0.1.0-test"] {
        let found = update(&installed(), version, &archive, &archive, &key(1)).await.unwrap();
        assert!(found.is_none(), "{version}");
    }
}

#[tokio::test]
async fn only_what_the_right_key_signed_is_taken() {
    let old = installed();
    let good = pack(&[("loft", &program("0.2.0"))]);
    let bad = pack(&[("loft", &program("0.2.1"))]);
    let wrong_key = update(&old, "0.2.0", &good, &good, &key(2)).await;
    assert!(matches!(wrong_key, Err(Error::NotGenuine)));
    let exchanged = update(&old, "0.2.0", &bad, &good, &key(1)).await;
    assert!(matches!(exchanged, Err(Error::NotGenuine)));
    let longer = [&good[..], b"more"].concat();
    let longer = update(&old, "0.2.0", &longer, &good, &key(1)).await;
    assert!(matches!(longer, Err(Error::NotGenuine)));

    let sealed = String::from_utf8(release("0.2.0", &good).seal(&key(1))).unwrap();
    let public = key(1).verifying_key().to_bytes();
    assert!(Release::open(sealed.as_bytes(), &public).is_ok());
    let changed = sealed.replace("0.2.0", "0.3.0");
    assert!(matches!(Release::open(changed.as_bytes(), &public), Err(Error::NotGenuine)));
    assert_eq!(fs::read(&old.file).unwrap(), program("0.1.0"));
}

#[tokio::test]
async fn a_program_that_does_not_start_here_is_refused() {
    let old = installed();
    let broken: [&[u8]; 3] = [b"\x7fnot a program", b"#!/bin/sh\nexit 1\n", &program("0.3.0")];
    for content in broken {
        let archive = pack(&[("loft", content)]);
        let result = update(&old, "0.2.0", &archive, &archive, &key(1)).await;
        assert!(matches!(result, Err(Error::DoesNotStart(_))));
    }
    assert_eq!(fs::read(&old.file).unwrap(), program("0.1.0"));
}

#[tokio::test]
async fn an_archive_cannot_write_elsewhere() {
    let old = installed();
    let program = program("0.2.0");
    for files in [
        vec![("../loft", &program[..])],
        vec![("/tmp/loft-escaped", &program[..])],
        vec![("loft", &program[..]), ("other", b"x")],
        vec![],
    ] {
        let archive = pack(&files);
        let result = update(&old, "0.2.0", &archive, &archive, &key(1)).await;
        assert!(matches!(result, Err(Error::NotGenuine)), "{files:?}");
    }
    assert_eq!(fs::read(&old.file).unwrap(), program_old());
}

fn program_old() -> Vec<u8> {
    program("0.1.0")
}

#[tokio::test]
async fn a_folder_that_cannot_change_is_said_so() {
    let old = installed();
    let folder = old.file.parent().unwrap();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
    let archive = pack(&[("loft", &program("0.2.0"))]);
    let result = update(&old, "0.2.0", &archive, &archive, &key(1)).await;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(result, Err(Error::NotWritable)));
}

#[tokio::test]
async fn no_release_is_an_error_of_the_network() {
    let base = serve(vec![]).await;
    let updater = Updater::new(&base, [1; 32], "0.1.0".parse().unwrap()).unwrap();
    assert!(matches!(updater.look().await, Err(Error::Network(_))));
}
