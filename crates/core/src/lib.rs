//! Protocol-independent core of RustGate: the connection model, the encrypted
//! vault it is stored in, the server-identity trust store, and import and export.

pub mod model;
pub mod secret;
pub mod transfer;
pub mod trust;
pub mod vault;

pub use model::{Connection, Database, Protocol};
pub use secret::Secret;
