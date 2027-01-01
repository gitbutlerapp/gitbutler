//! Arguments for `undo`.

#![deny(missing_docs)]

/// Undo the last operation.
///
/// Uncommitted changes made since stay. If undoing has to write to the same lines, it refuses and
/// changes nothing. `but oplog restore` puts all files back as they were instead.
///
/// While you resolve a commit's conflicts, undo cancels that, along with what you changed there.
#[derive(Debug, clap::Parser)]
#[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
pub struct Platform {
    #[clap(flatten)]
    #[allow(missing_docs)]
    pub json: crate::args::atoms::JsonArg,
}
