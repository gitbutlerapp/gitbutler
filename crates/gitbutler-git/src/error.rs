/// A backend-agnostic operation error.
#[derive(Debug, thiserror::Error)]
pub enum Error<BE: std::error::Error + core::fmt::Debug + Send + Sync + 'static> {
    /// An otherwise backend-specific error that occurred and was not
    /// directly related to the inputs or repository state related to
    /// the operation, and instead occurred as a result of the backend
    /// executing the operation itself.
    #[error("backend error: {0}")]
    Backend(#[from] BE),
    /// Usually returned by a push or fetch operation.
    #[error("a ref-spec was not found: {0}")]
    RefNotFound(String),
    /// An authorized operation was attempted, but the authorization
    /// credentials were rejected by the remote (or further credentials
    /// were required).
    ///
    /// The inner error is the backend-specific error that may provide
    /// more context.
    #[error("authorization failed: {0}")]
    AuthorizationFailed(BE),
    #[error("no such remote: {0}")]
    NoSuchRemote(String, #[source] BE),
    /// An operation interacting with a Gerrit remote found that there
    /// were no new changes to process.
    #[error("no new changes: {0}")]
    GerritNoNewChanges(BE),
    #[error("remote already exists: {0}")]
    RemoteExists(String, #[source] BE),
    #[error(
        "the force push was blocked because the remote branch contains commits that would be overwritten"
    )]
    ForcePushProtection(BE),
    /// A push was rejected because it would not be a fast-forward — the remote branch moved and
    /// contains commits the local side does not. Recoverable by re-fetching and retrying.
    #[error("the push was rejected because the remote branch has moved (non-fast-forward)")]
    NonFastForward(BE),
    /// The remote itself turned a push down, with what it said. A hook or a branch rule can be
    /// behind it, but so can a race with another push or a fault on the server.
    #[error("The remote refused the push:\n{0}")]
    RemoteRejected(String),
}
