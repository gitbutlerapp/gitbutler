use bstr::BString;

use crate::{CliId, IdMap, id::UncommittedHunkOrFile, utils::change_source::ChangeSourceId};

#[derive(Debug, Clone)]
pub(crate) struct UncommittedFileWithId {
    /// The ID naming the whole file.
    pub cli_id: CliId,
    /// The worktree-relative path of the file.
    pub path: BString,
}

impl UncommittedFileWithId {
    /// The uncommitted files of `source`, ordered by path. Filtering by source keeps each
    /// checkout's changes under its own heading.
    pub fn in_source(id_map: &IdMap, source: &ChangeSourceId) -> Vec<Self> {
        let mut files: Vec<_> = (id_map.uncommitted_files.values())
            .filter(|file| file.source == *source)
            .map(|file| Self {
                path: file.path().to_owned(),
                cli_id: CliId::UncommittedHunkOrFile(UncommittedHunkOrFile::unread_file(file)),
            })
            .collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        files
    }
}
