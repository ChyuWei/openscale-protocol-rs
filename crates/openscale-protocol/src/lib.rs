//! Transport-independent scale protocols. Start with [ModelRegistry].
//! Sessions perform no I/O. Dispatch inputs in order, execute the returned
//! actions sequentially and stop a failed batch at the first I/O failure.
pub mod bia;
pub mod models;
pub mod protocol;
pub mod registry;
pub mod types;

pub use protocol::*;
pub use registry::*;
pub use time::{Date, Month};
pub use types::*;
pub use uuid::Uuid;
