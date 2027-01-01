//! GitButler utility library for pushing/fetching Git repositories
//! using the Git CLI.
//!
//! **Important Note:** This is an interim library. Please do not rely on it;
//! it's only used as a temporary measure in the GitButler app until we implement
//! a longer-term solution for managing Git operations.
#![deny(unsafe_code)]
#![allow(async_fn_in_trait)]
#![allow(unknown_lints)]

#[cfg(feature = "tokio")]
mod context;
mod error;
pub mod executor;
mod refspec;
mod repository;

#[cfg(feature = "tokio")]
pub use self::context::{
    GitContextExt, PushResult, fetch_objects_with_askpass, fetch_push_destination_with_askpass,
    fetch_with_askpass, git_failure, is_remote_rejection, prune_with_askpass, push_with_askpass,
    remote_failure_reason,
};
#[cfg(feature = "tokio")]
pub use self::executor::tokio;
pub use self::{
    error::Error,
    refspec::{Error as RefSpecError, RefSpec},
    repository::{clone, clone_directory_name, fetch, fetch_objects, prune, push},
};
