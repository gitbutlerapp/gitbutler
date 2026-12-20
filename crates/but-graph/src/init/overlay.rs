use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use anyhow::bail;
use but_core::{RefMetadata, ref_metadata};
use gix::{prelude::ReferenceExt, refs::Target, utils::str::precompose_path};

use crate::{
    Worktree, WorktreeKind,
    init::{Entrypoint, Overlay, walk::WorktreeByBranch},
};

impl Overlay {
    /// Serve the given `refs` from memory, as if they would exist.
    /// This is true only, however, if a real reference doesn't exist.
    pub fn with_references_if_new(
        mut self,
        refs: impl IntoIterator<Item = gix::refs::Reference>,
    ) -> Self {
        self.nonoverriding_references = refs.into_iter().collect();
        self
    }

    /// Serve the given `refs` from memory, which is like creating the reference or as if its value was set,
    /// completely overriding the value in the repository.
    pub fn with_references(mut self, refs: impl IntoIterator<Item = gix::refs::Reference>) -> Self {
        self.overriding_references.extend(refs);
        self
    }

    /// A list of references that should not be picked up anymore in the
    /// re-traversal.
    ///
    /// For example, if the `but_rebase::graph_rebase::Editor` converts a
    /// `Reference` step to a `None` step which is the equivalent of running
    /// `git update-ref -d`, it should no longer be part of the
    /// [`crate::Graph`], so we would list the particular reference as a dropped
    /// reference.
    pub fn with_dropped_references(
        mut self,
        refs: impl IntoIterator<Item = gix::refs::FullName>,
    ) -> Self {
        self.dropped_references.extend(refs);
        self
    }

    /// Override the starting position of the traversal by setting it to `id`,
    /// and optionally, by providing the `ref_name` that points to `id`.
    pub fn with_entrypoint(
        mut self,
        id: gix::ObjectId,
        ref_name: Option<gix::refs::FullName>,
    ) -> Self {
        if let Some((_id, ref_name)) = self.entrypoint {
            self.overriding_references
                .retain(|r| Some(&r.name) != ref_name.as_ref())
        }

        if let Some(ref_name) = &ref_name {
            self.overriding_references.push(gix::refs::Reference {
                name: ref_name.to_owned(),
                target: Target::Object(id),
                peeled: Some(id),
            })
        }
        self.entrypoint = Some((id, ref_name));
        self
    }

    /// Serve the given `branches` metadata from memory, as if they would exist,
    /// possibly overriding metadata of a ref that already exists.
    pub fn with_branch_metadata_override(
        mut self,
        refs: impl IntoIterator<Item = (gix::refs::FullName, ref_metadata::Branch)>,
    ) -> Self {
        self.meta_branches = refs.into_iter().collect();
        self
    }

    /// Serve the given workspace `metadata` from memory, as if they would exist,
    /// possibly overriding metadata of a workspace at that place
    pub fn with_workspace_metadata_override(
        mut self,
        metadata: Option<(gix::refs::FullName, ref_metadata::Workspace)>,
    ) -> Self {
        self.workspace = metadata;
        self
    }

    /// Serve the given ad-hoc branch stack order from memory.
    pub fn with_branch_stack_order_override(
        mut self,
        branches: impl IntoIterator<Item = gix::refs::FullName>,
    ) -> Self {
        self.branch_stack_orders
            .push(branches.into_iter().collect());
        self
    }
}

impl Overlay {
    pub(crate) fn into_parts<'repo, 'meta, T>(
        self,
        repo: &'repo gix::Repository,
        meta: &'meta T,
    ) -> (OverlayRepo<'repo>, OverlayMetadata<'meta, T>, Entrypoint)
    where
        T: RefMetadata,
    {
        let Overlay {
            nonoverriding_references,
            overriding_references,
            dropped_references,
            meta_branches,
            branch_stack_orders,
            workspace,
            entrypoint,
        } = self;
        // Construct BTreeMaps with a deterministic order from left to right.
        let mut or = BTreeMap::new();
        for reference in overriding_references {
            if !or.contains_key(&reference.name) {
                or.insert(reference.name.clone(), reference);
            }
        }
        let mut nor = BTreeMap::new();
        for reference in nonoverriding_references {
            if !nor.contains_key(&reference.name) {
                nor.insert(reference.name.clone(), reference);
            }
        }

        (
            OverlayRepo {
                nonoverriding_references: nor,
                overriding_references: or,
                dropped_references: dropped_references.into_iter().collect(),
                inner: repo,
            },
            OverlayMetadata {
                inner: meta,
                meta_branches,
                branch_stack_orders,
                workspace,
            },
            entrypoint,
        )
    }
}

type NameToReference = BTreeMap<gix::refs::FullName, gix::refs::Reference>;

pub(crate) struct OverlayRepo<'repo> {
    inner: &'repo gix::Repository,
    nonoverriding_references: NameToReference,
    overriding_references: NameToReference,
    dropped_references: BTreeSet<gix::refs::FullName>,
}

/// Whether reading the file of the reference `name` caused `err`, or `None` if it names no file.
fn is_about(err: &gix::Error, name: &gix::refs::FullName) -> Option<bool> {
    let path = match err.metadata().find_map(|values| values.get("path")) {
        Some(gix::error::MetadataValue::Path(path)) => path,
        _ => {
            let err = err.downcast_any_ref::<gix::refs::file::find::ReferenceDecode>()?;
            &err.relative_path
        }
    };
    let name = gix::path::from_bstr(name.as_bstr()).ok()?;
    // macOS may have decomposed the name of the file.
    Some(precompose_path(path.into()).ends_with(precompose_path(name)))
}

/// Note that functions with `'repo` in their return value technically leak the bare repo, and it's
/// up to us to ensure it's not actually used directly, or only such that the in-memory feature isn't bypassed.
impl<'repo> OverlayRepo<'repo> {
    pub fn try_find_reference(
        &self,
        ref_name: &gix::refs::FullNameRef,
    ) -> anyhow::Result<Option<gix::Reference<'repo>>> {
        if self.dropped_references.contains(ref_name) {
            Ok(None)
        } else if let Some(r) = self.overriding_references.get(ref_name) {
            Ok(Some(r.clone().attach(self.inner)))
        } else if let Some(rn) = self.inner.try_find_reference(ref_name)? {
            Ok(Some(rn))
        } else if let Some(r) = self.nonoverriding_references.get(ref_name) {
            Ok(Some(r.clone().attach(self.inner)))
        } else {
            Ok(None)
        }
    }

    /// The references whose names start with `prefix`, sorted by name, as the overlay sees them:
    /// without those it drops, with those it overrides in place of the repository's, and with
    /// those it adds where the repository has none of that name.
    ///
    /// Like in Git, a reference that can't be read is left out. Only if it may be one of `needed`,
    /// which is only called then, is that an error.
    pub fn references_with_prefix(
        &self,
        prefix: &str,
        needed: impl FnOnce() -> anyhow::Result<Vec<gix::refs::FullName>>,
    ) -> anyhow::Result<Vec<gix::Reference<'repo>>> {
        let mut by_name = BTreeMap::new();
        let mut unreadable = Vec::new();
        // TODO(gix): use `references().prefixed()` once past 0.91, which reads the packed ones first
        // and then misses those that `git pack-refs` moves there meanwhile.
        for reference in (self.inner.refs).loose_iter_prefixed(prefix.try_into()?)? {
            match reference {
                Ok(reference) => {
                    by_name.insert(reference.name.clone(), reference.attach(self.inner));
                }
                Err(err) if err.is_not_found() => {}
                Err(err) => unreadable.push(err),
            }
        }
        if let Some(packed) = self.inner.refs.cached_packed_buffer()? {
            let namespace = self.inner.refs.namespace.as_ref();
            let packed_prefix = match namespace {
                Some(namespace) => namespace.clone().into_namespaced_prefix(prefix.try_into()?),
                None => prefix.into(),
            };
            for reference in packed.iter_prefixed(packed_prefix)? {
                match reference.map(gix::refs::Reference::from) {
                    Ok(mut reference) => {
                        if let Some(namespace) = namespace {
                            reference.strip_namespace(namespace);
                        }
                        // A file of the same name that can't be read makes this one outdated.
                        if (unreadable.iter())
                            .any(|err| is_about(err, &reference.name) == Some(true))
                            && but_core::branch::has_loose_file(self.inner, reference.name.as_ref())
                        {
                            continue;
                        }
                        by_name
                            .entry(reference.name.clone())
                            .or_insert_with(|| reference.attach(self.inner));
                    }
                    Err(err) => unreadable.push(err),
                }
            }
        }
        if !unreadable.is_empty() {
            let needed = needed()?;
            for err in unreadable {
                if (needed.iter()).any(|name| is_about(&err, name).unwrap_or(true)) {
                    return Err(err.into());
                }
                tracing::warn!(?err, "Leaving out a reference that can't be read");
            }
            // It can also be there under a name that differs in case.
            for name in needed {
                self.inner.try_find_reference(&name)?;
            }
        }
        let has_prefix = |name: &gix::refs::FullName| name.as_bstr().starts_with(prefix.as_bytes());
        for (name, reference) in &self.nonoverriding_references {
            if has_prefix(name) {
                by_name
                    .entry(name.clone())
                    .or_insert_with(|| reference.clone().attach(self.inner));
            }
        }
        for (name, reference) in &self.overriding_references {
            if has_prefix(name) {
                by_name.insert(name.clone(), reference.clone().attach(self.inner));
            }
        }
        for name in &self.dropped_references {
            by_name.remove(name);
        }
        Ok(by_name.into_values().collect())
    }

    pub fn find_reference(
        &self,
        ref_name: &gix::refs::FullNameRef,
    ) -> anyhow::Result<gix::Reference<'repo>> {
        if self.dropped_references.contains(ref_name) {
            bail!(
                "Failed to find reference {ref_name} due to it being dropped in the traversal overlay"
            );
        }
        if let Some(r) = self.overriding_references.get(ref_name) {
            return Ok(r.clone().attach(self.inner));
        }
        Ok(self.inner.find_reference(ref_name).or_else(|err| {
            if err.is_not_found()
                && let Some(r) = self.nonoverriding_references.get(ref_name)
            {
                Ok(r.clone().attach(self.inner))
            } else {
                Err(err)
            }
        })?)
    }

    /// The branches checked out in any worktree, also if they can't be read.
    pub fn checked_out_branches(&self) -> anyhow::Result<Vec<gix::refs::FullName>> {
        let linked = (self.inner.worktrees()?.into_iter())
            .filter_map(|proxy| proxy.into_repo_with_possibly_inaccessible_worktree().ok());
        Ok(std::iter::once(self.inner.main_repo()?)
            .chain(linked)
            .filter_map(|repo| match repo.find_reference("HEAD").ok()?.target() {
                gix::refs::TargetRef::Symbolic(name) => Some(name.to_owned()),
                gix::refs::TargetRef::Object(_) => None,
            })
            .collect())
    }

    pub fn config_snapshot(&self) -> gix::config::Snapshot<'repo> {
        self.inner.config_snapshot()
    }

    pub fn branch_remote_tracking_ref_name(
        &self,
        name: &gix::refs::FullNameRef,
        direction: gix::remote::Direction,
    ) -> Option<gix::Result<Cow<'_, gix::refs::FullNameRef>>> {
        self.inner
            .branch_remote_tracking_ref_name(name, direction)
            .map(|result| result.map(Cow::Owned))
    }

    pub fn remote_names(&self) -> gix::remote::Names {
        self.inner.remote_names()
    }

    /// This is a bit tricky but aims to map the `HEAD` targets of the main worktree to what possibly was overridden
    /// via `main_head_referent`. The idea is that this is the entrypoint, which is assumed to be `HEAD`
    ///
    /// ### Shortcoming
    ///
    /// For now, it can only remap the first HEAD reference. For this to really work, we need proper in-memory overrides
    /// or a way to have overrides 'for real'.
    /// Also, we don't want `main_head_referent` to be initialised from the entrypoint, which we equal to be `HEAD`.
    /// But this invariant can fall apart easily and is caller dependent, as we use it to see the graph *as if* `HEAD` would
    /// be in another position - but that doesn't affect the worktree ref at all.
    pub fn worktree_branches(
        &self,
        main_head_referent: Option<&gix::refs::FullNameRef>,
    ) -> anyhow::Result<WorktreeByBranch> {
        /// If `main_head_referent` is set, it means this is an overridden reference of the `HEAD` of the repo the graph is built in.
        /// If `None`, `head` belongs to another worktree. Completely unrelated to linked or main.
        fn maybe_insert_head(
            head: Option<gix::Head<'_>>,
            main_head_referent: Option<&gix::refs::FullNameRef>,
            overriding: &NameToReference,
            out: &mut WorktreeByBranch,
            owned_by_repo: bool,
        ) -> anyhow::Result<()> {
            let Some(head) = head else {
                return Ok(());
            };
            let Some(wt) = head.repo().worktree() else {
                return Ok(());
            };
            let wd = Worktree {
                kind: match wt.id()? {
                    None => WorktreeKind::Main,
                    Some(id) => WorktreeKind::LinkedId(id.to_owned()),
                },
                owned_by_repo,
            };

            out.entry("HEAD".try_into().expect("valid"))
                .or_default()
                .push(wd.clone());
            let mut ref_chain = Vec::new();
            // Is this the repo that the overrides were applied on?
            let mut cursor = if let Some(head_name) = main_head_referent {
                overriding
                    .get(head_name)
                    .map(|overridden_head| overridden_head.clone().attach(head.repo()))
                    .or_else(|| head.try_into_referent())
            } else {
                head.try_into_referent()
            };
            while let Some(ref_) = cursor {
                ref_chain.push(ref_.name().to_owned());
                if overriding
                    .get(ref_.name())
                    .is_some_and(|r| r.target.try_name() != ref_.target().try_name())
                {
                    bail!(
                        "SHORTCOMING: cannot deal with {ref_:?} overridden to a different symbolic name to follow"
                    )
                }
                cursor = ref_.follow().transpose()?;
            }
            for name in ref_chain {
                out.entry(name).or_default().push(wd.clone());
            }

            Ok(())
        }

        let mut map = BTreeMap::new();
        maybe_insert_head(
            self.inner.head().ok(),
            main_head_referent,
            &self.overriding_references,
            &mut map,
            true,
        )?;

        let mut repo_is_linked = false;
        let current_dir = std::env::current_dir()?;
        let repo_real_path = gix::path::realpath_opts(
            self.inner.path(),
            &current_dir,
            gix::path::realpath::MAX_SYMLINKS,
        )?;
        for proxy in self.inner.worktrees()? {
            let repo = proxy.into_repo_with_possibly_inaccessible_worktree()?;
            let linked_repo_real_path = gix::path::realpath_opts(
                repo.path(),
                &current_dir,
                gix::path::realpath::MAX_SYMLINKS,
            )?;
            if linked_repo_real_path == repo_real_path {
                repo_is_linked = true;
                continue;
            }
            maybe_insert_head(
                repo.head().ok(),
                None,
                &self.overriding_references,
                &mut map,
                false,
            )?;
        }
        if repo_is_linked && let Ok(main_repo) = self.inner.main_repo() {
            maybe_insert_head(
                main_repo.head().ok(),
                None,
                &self.overriding_references,
                &mut map,
                false,
            )?;
        }
        Ok(map)
    }
}

pub(crate) struct OverlayMetadata<'meta, T> {
    inner: &'meta T,
    meta_branches: Vec<(gix::refs::FullName, ref_metadata::Branch)>,
    branch_stack_orders: Vec<Vec<gix::refs::FullName>>,
    workspace: Option<(gix::refs::FullName, ref_metadata::Workspace)>,
}

impl<T> OverlayMetadata<'_, T>
where
    T: RefMetadata,
{
    pub fn iter_workspaces(
        &self,
    ) -> impl Iterator<Item = (gix::refs::FullName, ref_metadata::Workspace)> {
        self.inner
            .iter()
            .filter_map(Result::ok)
            .filter_map(|(ref_name, item)| {
                item.downcast::<ref_metadata::Workspace>()
                    .ok()
                    .map(|ws| (ref_name, ws))
            })
            .map(|(ref_name, ws)| {
                if let Some((_ws_ref, ws_override)) = self
                    .workspace
                    .as_ref()
                    .filter(|(ws_ref, _ws_data)| *ws_ref == ref_name)
                {
                    (ref_name, ws_override.clone())
                } else {
                    (ref_name, (*ws).clone())
                }
            })
    }

    pub fn workspace_opt(
        &self,
        ref_name: &gix::refs::FullNameRef,
    ) -> anyhow::Result<Option<ref_metadata::Workspace>> {
        if let Some((_ws_ref, ws_meta)) = self
            .workspace
            .as_ref()
            .filter(|(ws_ref, _ws_meta)| ws_ref.as_ref() == ref_name)
        {
            return Ok(Some(ws_meta.clone()));
        }
        let opt = self.inner.workspace_opt(ref_name)?;
        Ok(opt.map(|ws_data| ws_data.clone()))
    }

    pub fn branch_opt(
        &self,
        ref_name: &gix::refs::FullNameRef,
    ) -> anyhow::Result<Option<ref_metadata::Branch>> {
        if let Some(overlay_branch) = self
            .meta_branches
            .iter()
            .find_map(|(rn, branch)| (rn.as_ref() == ref_name).then(|| branch.clone()))
        {
            return Ok(Some(overlay_branch));
        }
        let opt = self.inner.branch_opt(ref_name)?;
        Ok(opt.map(|data| data.clone()))
    }

    pub fn branch_stack_order(
        &self,
        ref_name: &gix::refs::FullNameRef,
    ) -> anyhow::Result<Option<Vec<gix::refs::FullName>>> {
        if let Some(branches) = self
            .branch_stack_orders
            .iter()
            .find(|branches| branches.iter().any(|branch| branch.as_ref() == ref_name))
        {
            return Ok(Some(branches.clone()));
        }
        self.inner.branch_stack_order(ref_name)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::OverlayRepo;

    fn list(repo: &gix::Repository, prefix: &str) -> anyhow::Result<Vec<String>> {
        let overlay = OverlayRepo {
            inner: repo,
            nonoverriding_references: BTreeMap::new(),
            overriding_references: BTreeMap::new(),
            dropped_references: BTreeSet::new(),
        };
        let listed = overlay.references_with_prefix(prefix, || Ok(Vec::new()))?;
        let names = listed.iter().map(|it| it.name().as_bstr().to_string());
        Ok(names.collect())
    }

    #[test]
    fn packed_references_go_by_their_full_name() -> anyhow::Result<()> {
        let tmp = but_testsupport::gix_testtools::scripted_fixture_writable("scenarios.sh")
            .map_err(anyhow::Error::from_boxed)?;
        let mut repo = but_testsupport::open_repo(&tmp.path().join("history-below-target"))?;
        but_testsupport::invoke_bash(
            "git update-ref refs/remotes/healthy/main HEAD
             git update-ref refs/namespaces/ns/refs/remotes/healthy/main HEAD
             git update-ref refs/namespaces/ns/refs/remotes/only/here HEAD
             git pack-refs --all
             mkdir -p .git/refs/remotes/mirror/refs/remotes/healthy
             touch .git/refs/remotes/mirror/refs/remotes/healthy/main",
            &repo,
        );
        assert!(
            list(&repo, "refs/remotes/")?.contains(&"refs/remotes/healthy/main".into()),
            "a damaged one whose name ends with it is another"
        );

        repo.refs.namespace = Some(gix::refs::namespace::expand("ns")?);
        assert_eq!(
            list(&repo, "refs/remotes/")?,
            ["refs/remotes/healthy/main", "refs/remotes/only/here"],
            "only the namespace's packed ones show, without it in their names"
        );
        let dir = repo
            .git_dir()
            .join("refs/namespaces/ns/refs/remotes/healthy");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("main"), "")?;
        assert_eq!(
            list(&repo, "refs/remotes/")?,
            ["refs/remotes/only/here"],
            "a file that can't be read outdates what's packed"
        );
        Ok(())
    }

    #[test]
    fn packing_references_meanwhile_loses_none() -> anyhow::Result<()> {
        let tmp = but_testsupport::gix_testtools::scripted_fixture_writable("scenarios.sh")
            .map_err(anyhow::Error::from_boxed)?;
        let repo = but_testsupport::open_repo(&tmp.path().join("history-below-target"))?;
        let tip = repo.head_id()?.to_string();
        for _ in 0..10 {
            for n in 0..400 {
                let dir = repo.git_dir().join(format!("refs/heads/many/{}", n % 10));
                std::fs::create_dir_all(&dir)?;
                std::fs::write(dir.join(n.to_string()), &tip)?;
            }
            let mut pack = but_testsupport::git(&repo)
                .args(["pack-refs", "--all"])
                .spawn()?;
            while pack.try_wait()?.is_none() {
                assert_eq!(
                    list(&repo, "refs/heads/many/")?.len(),
                    400,
                    "none goes missing while they move"
                );
            }
            assert!(pack.wait()?.success(), "`git pack-refs` moved them all");
        }
        Ok(())
    }
}
