//! Files between people: sealing one into chunks, fetching the chunks from whoever has them, and
//! what must not go out or come in with them. No I/O.

mod import;
mod name;
mod photo;
mod place;
mod pulls;

pub use import::Import;
pub use name::safe_name;
pub use photo::{Format, dimensions};
pub use place::{Place, forget_place};
pub use pulls::{Ask, Pulls};

use loft_data::FileId;

/// Where a chunk is stored. The chunks of a file follow each other.
pub fn chunk_key(file: FileId, chunk: u32) -> Vec<u8> {
    [&file.0[..], &chunk.to_be_bytes()].concat()
}

pub fn parse_chunk_key(key: &[u8]) -> Option<(FileId, u32)> {
    let (file, chunk) = key.split_at_checked(32)?;
    Some((FileId(file.try_into().ok()?), u32::from_be_bytes(chunk.try_into().ok()?)))
}
