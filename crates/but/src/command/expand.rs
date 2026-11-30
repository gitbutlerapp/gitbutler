use but_core::HunkHeader;
use serde::Serialize;

use crate::{
    CliId, CliResult, IdMap,
    args::atoms::CliIdArg,
    id::{CommitId, CommittedFileId, CommittedHunk},
    theme::Theme,
    utils::{
        CliOutput, CliOutputHuman, WriteWithUtils,
        change_source::{ChangeSourceId, InvokedFrom},
    },
};

/// What a CLI ID matched.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Resource {
    Commit {
        change_id: Option<String>,
        commit_id: String,
    },
    Branch {
        short_id: String,
        name: String,
    },
    UncommittedFile {
        path: String,
    },
    UncommittedHunk {
        path: String,
        hunk_header: String,
    },
    CommittedFile {
        commit_id: String,
        path: String,
    },
    CommittedHunk {
        commit_id: String,
        path: String,
        hunk_header: String,
    },
    PathPrefix {
        path: String,
    },
    Uncommitted,
    WorktreeUncommitted {
        name: String,
    },
    Stack {
        stack_id: String,
    },
}

impl std::fmt::Display for Resource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Resource::Commit {
                change_id,
                commit_id,
            } => {
                write!(f, "commit:")?;
                if let Some(change_id) = change_id {
                    write!(f, " {change_id}")?;
                }
                write!(f, " {commit_id}")
            }
            Resource::Branch { short_id, name } => write!(f, "branch: {short_id} {name}"),
            Resource::UncommittedFile { path } => write!(f, "uncommitted file: {path}"),
            Resource::UncommittedHunk { path, hunk_header } => {
                write!(f, "uncommitted hunk: {path} {hunk_header}")
            }
            Resource::CommittedFile { commit_id, path } => {
                write!(f, "committed file: {commit_id} {path}")
            }
            Resource::CommittedHunk {
                commit_id,
                path,
                hunk_header,
            } => {
                write!(f, "committed hunk: {commit_id} {path} {hunk_header}")
            }
            Resource::PathPrefix { path } => write!(f, "path prefix: {path}"),
            Resource::Uncommitted => f.write_str("uncommitted area"),
            Resource::WorktreeUncommitted { name } => {
                write!(f, "worktree uncommitted area: {name}")
            }
            Resource::Stack { stack_id } => write!(f, "stack: {stack_id}"),
        }
    }
}

pub struct ExpandOutcome {
    resources: Vec<Resource>,
}

impl CliOutputHuman for ExpandOutcome {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        _theme: &'static Theme,
    ) -> anyhow::Result<()> {
        writeln!(out, "Matches: {}", self.resources.len())?;
        writeln!(out)?;
        for resource in self.resources {
            writeln!(out, "{resource}")?;
        }
        Ok(())
    }
}

/// The output of `but _expand --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExpandJson {
    /// The number of resources the ID matched.
    matches: usize,
    /// What the ID matched.
    resources: Vec<Resource>,
}

impl CliOutput for ExpandOutcome {
    type Json = ExpandJson;

    fn on_json(self) -> ExpandJson {
        ExpandJson {
            matches: self.resources.len(),
            resources: self.resources,
        }
    }
}

pub fn handle(
    ctx: &but_ctx::Context,
    cli_id: CliIdArg,
    invoked_from: &InvokedFrom,
) -> CliResult<ExpandOutcome> {
    let guard = ctx.shared_worktree_access();
    let id_map = IdMap::new_from_context(ctx, guard.read_permission(), Some(invoked_from))?;
    let repo = ctx.repo.get()?;
    let matches = cli_id.parse(&repo, &id_map)?;
    if let Some(segment) = matches.iter().find_map(|id| match id {
        CliId::AnonymousSegment(segment) => Some(segment),
        _ => None,
    }) {
        return Err(crate::args::atoms::anonymous_segment_error(&segment.id));
    }
    let resources = matches
        .into_iter()
        .flat_map(resources_from_cli_id)
        .collect();

    Ok(ExpandOutcome { resources })
}

fn resources_from_cli_id(cli_id: CliId) -> Vec<Resource> {
    match cli_id {
        CliId::Commit {
            commit:
                CommitId {
                    commit_id,
                    change_id,
                    ..
                },
            id: _,
        } => vec![Resource::Commit {
            change_id: change_id.map(|id| id.to_string()),
            commit_id: commit_id.to_string(),
        }],
        CliId::Branch(branch) => vec![Resource::Branch {
            short_id: branch.id,
            name: branch.name,
        }],
        CliId::AnonymousSegment(_) => {
            unreachable!("anonymous segments are rejected before resource conversion")
        }
        CliId::UncommittedHunkOrFile(uncommitted) if uncommitted.is_entire_file => {
            vec![Resource::UncommittedFile {
                path: uncommitted.hunks.first().hunk.path.to_string(),
            }]
        }
        CliId::UncommittedHunkOrFile(uncommitted) => uncommitted
            .hunks
            .into_iter()
            .map(|id_and_hunk| Resource::UncommittedHunk {
                path: id_and_hunk.hunk.path.to_string(),
                hunk_header: id_and_hunk
                    .hunk
                    .hunk_header
                    .map(format_hunk_header)
                    .unwrap_or_else(|| "<no hunk header>".to_string()),
            })
            .collect(),
        CliId::CommittedFile {
            committed_file: CommittedFileId {
                commit_id, path, ..
            },
            id: _,
        } => vec![Resource::CommittedFile {
            commit_id: commit_id.to_string(),
            path: path.to_string(),
        }],
        CliId::CommittedHunk(CommittedHunk {
            committed_file: CommittedFileId {
                commit_id, path, ..
            },
            hunk,
            ..
        }) => vec![Resource::CommittedHunk {
            commit_id: commit_id.to_string(),
            path: path.to_string(),
            hunk_header: hunk
                .hunk_header
                .map(format_hunk_header)
                .unwrap_or_else(|| "<no hunk header>".to_string()),
        }],
        CliId::PathPrefix { id, .. } => vec![Resource::PathPrefix { path: id }],
        CliId::UncommittedArea {
            source: ChangeSourceId::Head,
            ..
        } => vec![Resource::Uncommitted],
        CliId::UncommittedArea {
            source: ChangeSourceId::Worktree(name),
            ..
        } => vec![Resource::WorktreeUncommitted {
            name: name.to_string(),
        }],
        CliId::Stack { stack_id, .. } => vec![Resource::Stack {
            stack_id: stack_id.to_string(),
        }],
    }
}

fn format_hunk_header(header: HunkHeader) -> String {
    format!(
        "@@ -{},{} +{},{} @@",
        header.old_start, header.old_lines, header.new_start, header.new_lines
    )
}
