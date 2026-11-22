//! A portable boundary between an application and its frontends.
//!
//! A host binds an already authorized connection to [`Host`]. Requests carry
//! operations, never account identities or a claim to local human authority.
//! The host remains responsible for authorization, native command semantics and
//! event provenance. This crate creates no processes, network listeners or files.

mod bounded;
mod events;
mod host;
mod protocol;
mod validation;

pub use bounded::{decode_request, decode_response, encode_request, encode_response, encoded_len};
pub use events::{EventBuffer, EventLimits};
pub use host::{dispatch, Access, Host, HostFuture};
pub use protocol::*;

#[cfg(test)]
mod tests;
