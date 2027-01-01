//! Arguments for `redo`.

#![deny(missing_docs)]

/// Redo the last undo.
///
/// Uncommitted changes made since stay. If redoing has to write to the same lines, it refuses and
/// changes nothing.
#[derive(Debug, clap::Parser)]
#[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
pub struct Platform {
    #[clap(flatten)]
    #[allow(missing_docs)]
    pub json: crate::args::atoms::JsonArg,
}
