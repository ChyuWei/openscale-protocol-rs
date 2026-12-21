//! Transport-independent scale protocols. Start with [`ModelRegistry`].
//! Sessions perform no I/O. Dispatch inputs in order, execute the returned
//! actions sequentially and stop a failed batch at the first I/O failure.
//!
//! ```
//! use openscale_protocol::{DeviceInfo, ModelRegistry, models::keep::se};
//!
//! let device = DeviceInfo {
//!     name: Some("Keep_SE_01".into()),
//!     ..DeviceInfo::default()
//! };
//! let candidates = ModelRegistry::detect(&device);
//! assert!(candidates.iter().any(|model| model.model_id == se::ID));
//! ```
//!
//! For GATT devices, verify the discovered characteristics with
//! [`ModelDescriptor::confirm_gatt`] before starting a [`GattScaleSession`].

#![warn(missing_debug_implementations)]

pub mod bia;
pub mod models;
mod protocol;
mod registry;
mod types;

pub use protocol::*;
pub use registry::*;
pub use time::{Date, Month};
pub use types::*;
pub use uuid::Uuid;
