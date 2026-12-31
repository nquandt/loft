//! Replaces the installed desktop program with a newer release, without an administrator.
//!
//! A release is one signed file, `release.json`, and one archive for each kind of computer. The
//! public key is built into the program, so whoever holds the web address still cannot give out a
//! program. An archive holds exactly one thing: `loft.app`, `loft` or `loft.exe`.

mod install;
mod release;

use std::fmt;

pub use install::{Install, Ready};
pub use release::{Archive, Release, target};
use semver::Version;

const NAME: &str = "release.json";
const LARGEST_RELEASE: usize = 64 * 1024;

#[derive(Debug)]
pub enum Error {
    /// No answer, or not the expected one.
    Network(String),
    /// Not signed with the right key, or damaged.
    NotGenuine,
    /// The release has nothing for this kind of computer.
    NoArchive,
    /// The program is in a folder that this person cannot change.
    NotWritable,
    /// The new program does not start here.
    DoesNotStart(String),
    Io(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(why) => write!(f, "the download did not work ({why})"),
            Self::NotGenuine => f.write_str("the download is damaged or not from loft"),
            Self::NoArchive => f.write_str("this version is not made for this kind of computer"),
            Self::NotWritable => f.write_str("loft is in a folder that it cannot change"),
            Self::DoesNotStart(why) => write!(f, "the new version does not start here ({why})"),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        // Without the address: it is long, and says nothing to a person.
        Self::Network(error.without_url().to_string())
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Looks for releases at one address and gets them.
pub struct Updater {
    base: String,
    key: [u8; 32],
    current: Version,
    client: reqwest::Client,
}

impl Updater {
    /// `base` is the page of all releases, as GitHub lays it out. `key` is the public key.
    pub fn new(base: &str, key: [u8; 32], current: Version) -> Result<Self> {
        // An error only says that there is one already.
        #[expect(deprecated, reason = "the same as iroh; the signature makes a release genuine")]
        rustls::crypto::ring::default_provider().install_default().ok();
        let client = reqwest::Client::builder()
            .https_only(base.starts_with("https:"))
            .connect_timeout(std::time::Duration::from_secs(20))
            .read_timeout(std::time::Duration::from_secs(30))
            .user_agent("loft")
            .build()?;
        Ok(Self { base: base.trim_end_matches('/').into(), key, current, client })
    }

    /// The newest release, if it is newer than this program.
    pub async fn look(&self) -> Result<Option<Release>> {
        let address = format!("{}/latest/download/{NAME}", self.base);
        let bytes = self.bytes(&address, LARGEST_RELEASE, |_| ()).await?;
        let release = Release::open(&bytes, &self.key)?;
        Ok((release.version > self.current).then_some(release))
    }

    /// Downloads and checks the program of this release. Nothing changes before `Ready::install`.
    /// `progress` gets the bytes so far.
    pub async fn get(
        &self,
        release: &Release,
        install: &Install,
        progress: impl FnMut(u64),
    ) -> Result<Ready> {
        let archive = release.archives.get(&target()).ok_or(Error::NoArchive)?;
        let address = format!("{}/download/v{}/{}", self.base, release.version, archive.name);
        let size = usize::try_from(archive.size).map_err(|_| Error::NotGenuine)?;
        let bytes = self.bytes(&address, size, progress).await?;
        if !archive.is(&bytes) {
            return Err(Error::NotGenuine);
        }
        install.prepare(&bytes, &release.version)
    }

    async fn bytes(
        &self,
        address: &str,
        most: usize,
        mut progress: impl FnMut(u64),
    ) -> Result<Vec<u8>> {
        let mut response = self.client.get(address).send().await?.error_for_status()?;
        let mut bytes = Vec::new();
        while let Some(part) = response.chunk().await? {
            if bytes.len() + part.len() > most {
                return Err(Error::NotGenuine);
            }
            bytes.extend_from_slice(&part);
            progress(bytes.len() as u64);
        }
        Ok(bytes)
    }
}
