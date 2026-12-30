//! SQLite, on a thread of its own: `commit` waits for the disk, and the key store may even
//! wait for the person.

mod disk;
mod key;

use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;

use disk::Database;
pub use key::KeySource;
use tokio::sync::oneshot;

use crate::{Batch, Error, Result, Rows};

type Job = Box<dyn FnOnce(&mut Database) + Send>;

pub(crate) struct Disk {
    /// The thread ends, and the file is closed, when this is dropped and all jobs are done.
    jobs: mpsc::Sender<Job>,
}

impl Disk {
    pub(crate) async fn open(path: PathBuf, key: KeySource) -> Result<(Self, bool)> {
        let (jobs, queue) = mpsc::channel::<Job>();
        let (reply, opened) = oneshot::channel();
        thread::Builder::new()
            .name("loft-store".into())
            .spawn(move || match Database::open(&path, &key) {
                Ok((mut database, created)) => {
                    if reply.send(Ok(created)).is_ok() {
                        queue.into_iter().for_each(|job| job(&mut database));
                    }
                }
                Err(error) => drop(reply.send(Err(error))),
            })
            .map_err(|e| Error::Io(e.to_string()))?;
        let created = opened.await.map_err(|_| Error::Closed)??;
        Ok((Self { jobs }, created))
    }

    pub(crate) async fn load(&self, prefix: &[u8]) -> Result<Rows> {
        let prefix = prefix.to_vec();
        self.run(move |database| database.load(&prefix)).await
    }

    pub(crate) async fn keys(&self, prefix: &[u8]) -> Result<Vec<Vec<u8>>> {
        let prefix = prefix.to_vec();
        self.run(move |database| database.keys(&prefix)).await
    }

    pub(crate) async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let key = key.to_vec();
        self.run(move |database| database.get(&key)).await
    }

    pub(crate) async fn commit(&self, batch: Batch) -> Result<()> {
        self.run(move |database| database.commit(batch)).await
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Database) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (reply, result) = oneshot::channel();
        let job: Job = Box::new(move |database| drop(reply.send(work(database))));
        self.jobs.send(job).map_err(|_| Error::Closed)?;
        result.await.map_err(|_| Error::Closed)?
    }
}
