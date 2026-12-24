use std::path::{Path, PathBuf};

use but_api::legacy::repo;
use but_core::ref_metadata::LocalRefName;
use but_ctx::Context;
use gix::url::Scheme;

use crate::{
    CliError, CliResult,
    args::clone::Platform,
    bad_input,
    setup::infer_target,
    theme::{self, Paint, Theme},
    utils::{
        CliOutput, CliOutputHuman, IntermediateChannel, WriteWithUtils, rejection::shell_quote,
    },
};

/// Clone a repository and return the directory it is in, for [`set_up()`] to continue there.
pub async fn clone(
    args: Platform,
    current_dir: &Path,
    out: IntermediateChannel<'_>,
) -> CliResult<PathBuf> {
    let op = CloneOperation::resolve(args, current_dir)?;
    // Git reports a directory it can't create like a remote it can't reach.
    let is_new = !op.directory.exists();
    std::fs::create_dir_all(&op.directory).map_err(|err| {
        bad_input(format!("Can't create {}: {err}", op.directory.display()))
            .hint("Pass a directory you can write to with `but clone <repository> <directory>`")
    })?;
    let result = repo::git_clone_repository_from(
        &op.repository,
        &op.directory,
        current_dir,
        out.shows_progress(),
    )
    .await;
    if let Err(err) = result {
        if is_new {
            // This fails if Git kept what it cloned.
            std::fs::remove_dir(&op.directory).ok();
        }
        return Err(op.failure(err));
    }
    Ok(op.directory)
}

struct CloneOperation {
    repository: String,
    directory: PathBuf,
}

impl CloneOperation {
    fn resolve(args: Platform, current_dir: &Path) -> CliResult<Self> {
        let Platform {
            repository,
            directory,
            json: _,
        } = args;
        let current_dir = std::path::absolute(current_dir)?;

        let directory = match &directory {
            Some(directory) => directory,
            None => repo::clone_directory_name(&repository)
                .map(Path::new)
                .ok_or_else(|| {
                    bad_input("The repository's name is missing")
                        .arg_name("repository")
                        .arg_value(&repository)
                        .hint("Pass a full URL, such as `https://github.com/<owner>/<repository>`")
                })?,
        };
        let directory = current_dir.join(directory);
        let is_free = match directory.read_dir() {
            Ok(mut entries) => entries.next().is_none(),
            Err(_) => !directory.exists(),
        };
        if !is_free {
            let mut hint =
                "Pass another directory with `but clone <repository> <directory>`".to_owned();
            if gix::open(&directory).is_ok() {
                hint = format!(
                    "It is a Git repository. Run `but -C {} status` to use it, or pass another \
                    directory with `but clone <repository> <directory>`",
                    shell_quote(&directory.to_string_lossy())
                );
            }
            return Err(bad_input(format!(
                "{} already exists and is not an empty directory",
                directory.display()
            ))
            .hint(hint)
            .into());
        }

        Ok(Self {
            repository,
            directory,
        })
    }

    /// Say what to do about `err`, which Git gave up on.
    fn failure(&self, err: anyhow::Error) -> CliError {
        let Some((_, stderr)) = repo::git_failure(&err) else {
            return err.into();
        };
        // Empty if Git wrote to the terminal itself.
        let reason = match stderr.split_once('\n') {
            Some((first, rest)) if first.starts_with("Cloning into ") => rest,
            _ => stderr,
        }
        .trim_end();

        if gix::open(&self.directory).is_ok() {
            let directory = self.directory.display();
            return bad_input(
                format!("Git cloned the repository into {directory}, then failed\n{reason}")
                    .trim_end(),
            )
            .hint(format!(
                "There is no need to clone again. If files are missing, fix what Git reports, \
                then run `git -C {} restore --staged --worktree :/`",
                shell_quote(&self.directory.to_string_lossy())
            ))
            .into();
        }

        let hint = match gix::url::parse(self.repository.as_str()).map(|url| url.scheme) {
            Ok(Scheme::File) => match self.repository.split('/').collect::<Vec<_>>()[..] {
                [owner, name]
                    if !owner.is_empty() && !owner.starts_with('.') && !name.is_empty() =>
                {
                    format!("If it is on GitHub, run `but clone https://github.com/{owner}/{name}`")
                }
                _ => "Pass the path of a local repository, or a full URL such as \
                    `https://github.com/<owner>/<repository>`"
                    .to_owned(),
            },
            Ok(Scheme::Http | Scheme::Https) => "Check the URL and your network connection. A \
                private repository looks like a missing one: for access, set up a Git credential \
                helper, use its SSH URL, or run `git clone`, which can ask for a password"
                .to_owned(),
            _ => "Check the URL and your network connection. A private repository looks like a \
                missing one if its host doesn't know your SSH key"
                .to_owned(),
        };
        bad_input(match reason {
            "" => "Git could not clone the repository",
            reason => reason,
        })
        .code("RemoteUnavailable")
        .hint(hint)
        .into()
    }
}

/// Choose the target branch of the project in `ctx`, which was just cloned.
pub fn set_up(ctx: &mut Context) -> anyhow::Result<CloneOutcome> {
    let target = infer_target(ctx)?;
    let is_empty = ctx
        .repo
        .get()?
        .references()?
        .remote_branches()?
        .next()
        .is_none();
    Ok(CloneOutcome {
        path: ctx.workdir_or_fail()?,
        target,
        is_empty,
    })
}

#[must_use]
pub struct CloneOutcome {
    path: PathBuf,
    /// `None` if the repository is empty, or if the remote has no default branch that can be one.
    target: Option<LocalRefName>,
    is_empty: bool,
}

impl CliOutputHuman for CloneOutcome {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> anyhow::Result<()> {
        let Self {
            path,
            target,
            is_empty,
        } = self;
        let path = path.display();
        let hint = match target {
            Some(target) => {
                let target = theme::Branch(target.as_local_full_name_ref());
                writeln!(out, "Cloned into {path} with target branch {target}")?;
                "run `but branch new <branch>` there to start a branch, or `but apply <branch>` to \
                work on one from the remote"
            }
            None if is_empty => {
                writeln!(out, "Cloned an empty repository into {path}")?;
                "add files there and run `but commit -m <message>` to create the first commit. Then \
                publish it with `git push`, as `but push` leaves out the target branch"
            }
            None => {
                writeln!(
                    out,
                    "Cloned into {path}, but the remote has no default branch to use as the target"
                )?;
                "run `git switch <branch>` there, then `but config target origin/<branch>`"
            }
        };
        writeln!(out, "\n{}", t.hint.paint(format!("Hint: {hint}")))?;
        Ok(())
    }
}

/// The output of `but clone --json`.
#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CloneJson {
    /// The absolute path of the directory the repository was cloned into.
    path: PathBuf,
    /// The name of the local branch that is the target, absent when the repository is empty or
    /// the remote has no default branch to use.
    #[serde(skip_serializing_if = "Option::is_none")]
    target_branch: Option<String>,
}

impl CliOutput for CloneOutcome {
    type Json = CloneJson;

    fn on_json(self) -> CloneJson {
        CloneJson {
            path: self.path,
            target_branch: self
                .target
                .map(|target| target.as_local_full_name_ref().shorten().to_string()),
        }
    }
}
