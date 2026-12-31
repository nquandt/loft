//! For the release workflow.
//!   release key                      a new key pair: the secret one, then the public one
//!   release seal VERSION FOLDER      writes FOLDER/release.json for the archives
//!                                    loft-<target>.tar.gz in it; LOFT_RELEASE_SECRET signs
//!   release check VERSION FOLDER KEY the same file, as the program would read it

use std::{collections::BTreeMap, env, error::Error, fs, path::Path};

use data_encoding::HEXLOWER;
use ed25519_dalek::SigningKey;
use loft_update::{Archive, Release};

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<_> = env::args().skip(1).collect();
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["key"] => {
            let mut secret = [0; 32];
            getrandom::fill(&mut secret)?;
            let public = SigningKey::from_bytes(&secret).verifying_key();
            println!("{}\n{}", HEXLOWER.encode(&secret), HEXLOWER.encode(public.as_bytes()));
        }
        ["seal", version, folder] => {
            let secret = bytes(&env::var("LOFT_RELEASE_SECRET")?)?;
            let release = read(version, folder)?;
            fs::write(
                Path::new(folder).join("release.json"),
                release.seal(&SigningKey::from_bytes(&secret)),
            )?;
            println!("{:?}", release.archives.keys());
        }
        ["check", version, folder, key] => {
            let sealed = fs::read(Path::new(folder).join("release.json"))?;
            if Release::open(&sealed, &bytes(key)?)? != read(version, folder)? {
                return Err("release.json does not describe these archives".into());
            }
        }
        _ => return Err("see the top of examples/release.rs".into()),
    }
    Ok(())
}

fn bytes(text: &str) -> Result<[u8; 32], Box<dyn Error>> {
    let found = HEXLOWER.decode(text.trim().as_bytes()).map_err(|_| "not a key")?;
    Ok(found.try_into().map_err(|_| "not a key")?)
}

fn read(version: &str, folder: &str) -> Result<Release, Box<dyn Error>> {
    let mut archives = BTreeMap::new();
    for file in fs::read_dir(folder)? {
        let name = file?.file_name().into_string().map_err(|_| "a strange file name")?;
        if let Some(target) = name.strip_prefix("loft-").and_then(|n| n.strip_suffix(".tar.gz")) {
            let archive = Archive::of(name.clone(), &fs::read(Path::new(folder).join(&name))?);
            archives.insert(target.to_owned(), archive);
        }
    }
    if archives.is_empty() {
        return Err("no archives".into());
    }
    Ok(Release { version: version.parse()?, archives })
}
