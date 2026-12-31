//! The part of Yeet that both apps share: identity, pairing, the encrypted
//! link between two devices, and file transfer.

pub mod cable;
pub mod command;
pub mod discovery;
pub mod engine;
pub mod identity;
mod pairing;
pub mod mirror;
mod net;
pub mod paths;
pub mod proto;
mod tls;
pub mod transfer;

pub use engine::{Config, Engine, Event, TransferInfo};
pub use proto::Role;
pub use transfer::Source;
