use bstr::{BStr, BString, ByteSlice};
use gix::diff::blob::{
    ResourceKind,
    platform::prepare_diff::Operation,
    unified_diff::{ConsumeBinaryHunk, ContextSize, HunkHeader},
};
use gix::filter::plumbing::encoding::{self, Detection, Encoding};
use serde::{Deserialize, Serialize};

use super::{ChangeState, UnifiedPatch};

/// A hunk as used in a [UnifiedPatch], which also contains all added and removed lines.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DiffHunk {
    /// The 1-based line number at which the previous version of the file started.
    pub old_start: u32,
    /// The non-zero amount of lines included in the previous version of the file.
    pub old_lines: u32,
    /// The 1-based line number at which the new version of the file started.
    pub new_start: u32,
    /// The non-zero amount of lines included in the new version of the file.
    pub new_lines: u32,
    /// A unified-diff formatted patch like:
    ///
    /// ```diff
    /// @@ -1,6 +1,8 @@
    /// This is the first line of the original text.
    /// -Line to be removed.
    /// +Line that has been replaced.
    ///  This is another line in the file.
    /// +This is a new line added at the end.
    /// ```
    ///
    /// The line separator is the one used in the original file and may be `LF` or `CRLF`.
    /// Note that the file-portion of the header isn't used here.
    ///
    /// Also note that this has possibly been decoded lossily, assuming UTF8 if the encoding couldn't be determined,
    /// replacing invalid codepoints with markers.
    #[serde(serialize_with = "but_serde::bstring_lossy::serialize")]
    #[cfg_attr(
        feature = "export-schema",
        schemars(schema_with = "but_schemars::bstring_lossy")
    )]
    pub diff: BString,
}
#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(DiffHunk);

impl std::fmt::Debug for DiffHunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if f.alternate() {
            write!(f, r#"DiffHunk("{}")"#, self.diff)
        } else {
            write!(f, r#"DiffHunk("{:?}")"#, self.diff)
        }
    }
}

impl UnifiedPatch {
    /// Determine how resources are converted to their form used for diffing.
    ///
    /// `ToGit` means that we want to see manifests of `git-lfs` for instance, or generally the result of 'clean' filters.
    /// Doing so also yields a more 'universal' form that is certainly helpful when displaying it in a user interface.
    pub const CONVERSION_MODE: gix::diff::blob::pipeline::Mode =
        gix::diff::blob::pipeline::Mode::ToGitUnlessBinaryToTextIsPresent;

    /// Given a worktree-relative `path` to a resource already tracked in Git, or one that is currently untracked,
    /// create a patch in unified diff format that turns `previous_state` into `current_state`, with the given
    /// amount of `context_lines`.
    /// If `previous_path` is not `None`, this indicates a rename happened, and would require both states to be given.
    /// If `None`, both resources are assumed to live in (or have lived in) `path`.
    /// Note that the path is relevant for reading `.gitattributes`, typically related to worktree or diff filters.
    ///
    /// `current_state` is either the state we know the resource currently has, or is `None`, if there is no current state.
    /// `previous_state`, if `None`, indicates the file is new so there is nothing to compare to.
    /// Otherwise, it's the state of the resource as previously known.
    /// Return `None` if the given states cannot produce a diff, typically because a submodule is involved.
    ///
    /// ### Special Types
    ///
    /// Note that *Submodules* won't render as patches, they have to be caught in the UI to render their previous hash
    /// and current hash directly.
    /// Type-changes, from file to submodule or vice-versa for instance, should be shown as typechange only, probably showing
    /// the old and the new type, without diff preview for now.
    pub fn compute(
        repo: &gix::Repository,
        path: &BStr,
        previous_path: Option<&BStr>,
        current_state: impl Into<Option<ChangeState>>,
        previous_state: impl Into<Option<ChangeState>>,
        context_lines: u32,
    ) -> anyhow::Result<Option<Self>> {
        let current_state = current_state.into();
        let mut cache = filter_from_state(repo, current_state, Self::CONVERSION_MODE)?;
        Self::compute_with_filter(
            repo,
            path,
            previous_path,
            current_state,
            previous_state,
            context_lines,
            &mut cache,
        )
    }

    /// Similar to [`Self::compute()`], but uses `diff_filter` to obtain the diff content.
    ///
    /// This is useful to assure it's clear which content is ultimately used for the produced uni-diff,
    /// as `filter` is responsible for that.
    pub fn compute_with_filter(
        repo: &gix::Repository,
        path: &BStr,
        previous_path: Option<&BStr>,
        current_state: impl Into<Option<ChangeState>>,
        previous_state: impl Into<Option<ChangeState>>,
        context_lines: u32,
        diff_filter: &mut gix::diff::blob::Platform,
    ) -> anyhow::Result<Option<Self>> {
        use gix::diff::blob;
        let current_state = current_state.into();
        let previous_state = previous_state.into();
        // A worktree file has no ID. Give the one in the index instead, as Git leaves CRLF alone
        // if the version there has it already.
        let current_id = match current_state {
            Some(state) if state.id.is_null() => repo
                .index_or_empty()?
                .entry_by_path(path)
                .map(|entry| entry.id)
                .or(Some(state.id)),
            _ => current_state.map(|state| state.id),
        };
        match diff_filter.set_resource(
            current_id,
            current_state.map_or_else(
                || {
                    previous_state
                        .expect("BUG: at least one non-none state")
                        .kind
                },
                |state| state.kind,
            ),
            path.as_bstr(),
            ResourceKind::NewOrDestination,
            repo,
        ) {
            Ok(()) => {}
            Err(err)
                if matches!(
                    err.downcast_any_ref::<blob::platform::set_resource::Error>(),
                    Some(
                        blob::platform::set_resource::Error::InvalidMode { .. }
                            | blob::platform::set_resource::Error::ConvertToDiffable { .. }
                    )
                ) =>
            {
                tracing::warn!(?err, %path, "ignoring diff processing failure");
                return Ok(None);
            }
            Err(err) => return Err(err.into()),
        };
        let actual_previous_path = previous_path.unwrap_or(path.as_bstr());
        match diff_filter.set_resource(
            previous_state.map(|state| state.id),
            previous_state.map_or_else(
                || {
                    current_state
                        .expect("BUG: at least one non-none state")
                        .kind
                },
                |state| state.kind,
            ),
            actual_previous_path,
            ResourceKind::OldOrSource,
            repo,
        ) {
            Ok(()) => {}
            Err(err)
                if matches!(
                    err.downcast_any_ref::<blob::platform::set_resource::Error>(),
                    Some(
                        blob::platform::set_resource::Error::InvalidMode { .. }
                            | blob::platform::set_resource::Error::ConvertToDiffable { .. }
                    )
                ) =>
            {
                tracing::warn!(?err, %actual_previous_path, "ignoring diff processing failure");
                return Ok(None);
            }
            Err(err) => return Err(err.into()),
        };

        let prep = diff_filter.prepare_diff()?;
        Ok(Some(match prep.operation {
            Operation::NeitherExists => {
                tracing::warn!(%path, "ignoring diff of two removed resources");
                return Ok(None);
            }
            Operation::InternalDiff { algorithm, change } => {
                #[derive(Default)]
                struct ProduceDiffHunk {
                    hunks: Vec<DiffHunk>,
                }
                impl gix::diff::blob::unified_diff::ConsumeBinaryHunkDelegate for ProduceDiffHunk {
                    fn consume_binary_hunk(
                        &mut self,
                        header: HunkHeader,
                        header_str: &str,
                        hunk: &[u8],
                    ) -> std::io::Result<()> {
                        self.hunks.push(DiffHunk {
                            old_start: header.before_hunk_start,
                            old_lines: header.before_hunk_len,
                            new_start: header.after_hunk_start,
                            new_lines: header.after_hunk_len,
                            diff: {
                                let mut buf = Vec::with_capacity(header_str.len() + hunk.len());
                                buf.extend_from_slice(header_str.as_bytes());
                                buf.extend_from_slice(hunk);
                                detect_and_convert_to_utf8(buf.into())
                            },
                        });
                        Ok(())
                    }
                }
                let input = change.patch_input();
                let diff = gix::diff::blob::diff_with_slider_heuristics(algorithm, &input);
                let (lines_added, lines_removed) = compute_line_changes(&diff);
                let hunks = gix::diff::blob::UnifiedDiff::new(
                    &diff,
                    &input,
                    ConsumeBinaryHunk::with_line_terminators(ProduceDiffHunk::default()),
                    ContextSize::symmetrical(context_lines),
                )
                .consume()?
                .hunks;
                UnifiedPatch::Patch {
                    is_result_of_binary_to_text_conversion: prep.old_or_new_is_derived,
                    hunks,
                    lines_added,
                    lines_removed,
                }
            }
            Operation::ExternalCommand { .. } => {
                unreachable!(
                    "BUG: `gix` disables this, as it knows we always need to be able to run our own diff machinery"
                )
            }
            Operation::SourceOrDestinationIsBinary => {
                use gix::diff::blob::platform::resource::Data;
                fn size_for_data(data: Data<'_>) -> Option<u64> {
                    match data {
                        Data::Missing | Data::Buffer { .. } => None,
                        Data::Binary { size } => Some(size),
                    }
                }
                let (old, new) = diff_filter
                    .resources()
                    .expect("prepare would have failed if a resource is missing");
                let size = size_for_data(old.data)
                    .or(size_for_data(new.data))
                    .expect("BUG: one of the resources must have been binary/too big");
                let big_file_size = repo.big_file_threshold()?;
                if size > big_file_size {
                    UnifiedPatch::TooLarge {
                        size_in_bytes: size,
                    }
                } else {
                    UnifiedPatch::Binary
                }
            }
        }))
    }
}

/// Decode a detected encoding and preserve the original hunk on ambiguity or conversion failure.
fn detect_and_convert_to_utf8(content: BString) -> BString {
    // The generated header and line prefixes are already ASCII, even for files forced to diff as text.
    if content.find_byte(0).is_some() {
        return content;
    }
    let Detection::Detected { encoding, .. } = encoding::detect(&content) else {
        return content;
    };
    if matches!(encoding, Encoding::Ascii | Encoding::Utf8) {
        return content;
    }

    encoding::convert(&content, encoding, Encoding::Utf8).map_or(content, Into::into)
}

fn compute_line_changes(diff: &gix::diff::blob::Diff) -> (u32, u32) {
    (diff.count_additions(), diff.count_removals())
}

/// Produce a filter from `repo` and `state` using `mode` that is able to perform diffs of `state`.
pub fn filter_from_state(
    repo: &gix::Repository,
    state: Option<ChangeState>,
    filter_mode: gix::diff::blob::pipeline::Mode,
) -> anyhow::Result<gix::diff::blob::Platform> {
    Ok(repo.diff_resource_cache(
        filter_mode,
        gix::diff::blob::pipeline::WorktreeRoots {
            old_root: None,
            new_root: state
                .filter(|state| state.id.is_null())
                .and_then(|_| repo.workdir().map(ToOwned::to_owned)),
        },
    )?)
}
