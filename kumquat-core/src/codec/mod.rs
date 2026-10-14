//! Audio codecs, written clean-room from the specifications in `docs/spec/` (docs/CLEAN-ROOM.md
//! "Codecs"): this code was written from those documents alone.

pub mod atrac3;
pub mod atrac3plus;
#[rustfmt::skip]
mod atrac3plus_tables;
pub mod riff;
