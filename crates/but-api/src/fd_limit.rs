//! How many files this process may have open at once.

/// Let this process open more files than the system starts it with, which on macOS is 256.
///
/// Every request being served has a few files open, so a few dozen of them at once can go past
/// that. Git then fails, or says that objects are missing. Call it at startup in a process that
/// serves many requests.
///
/// It never lowers the limit, and a failure is only logged. It does nothing on Windows.
pub fn raise_soft_limit() {
    #[cfg(unix)]
    {
        use nix::sys::resource::{Resource::RLIMIT_NOFILE, getrlimit, setrlimit};

        // As many as Apple says to ask for at most, OPEN_MAX in its headers.
        let raised = getrlimit(RLIMIT_NOFILE)
            .and_then(|(soft, hard)| setrlimit(RLIMIT_NOFILE, soft.max(hard.min(10_240)), hard));
        if let Err(err) = raised {
            tracing::warn!("couldn't raise how many files this process can open: {err}");
        }
    }
}
