//! Garbage collection for legacy workspace metadata.
#![forbid(unsafe_code)]

#[cfg(feature = "legacy")]
mod legacy;
#[cfg(feature = "legacy")]
pub use legacy::garbage_collect;
