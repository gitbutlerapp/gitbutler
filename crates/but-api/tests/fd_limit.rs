//! A test binary of its own, as the limit is the whole process's.
#![cfg(unix)]

use nix::sys::resource::{Resource::RLIMIT_NOFILE, getrlimit, rlim_t, setrlimit};

/// The soft limit after raising it from `soft`.
fn raised_from(soft: rlim_t) -> nix::Result<rlim_t> {
    let (_, hard) = getrlimit(RLIMIT_NOFILE)?;
    setrlimit(RLIMIT_NOFILE, soft, hard)?;
    but_api::fd_limit::raise_soft_limit();
    Ok(getrlimit(RLIMIT_NOFILE)?.0)
}

#[test]
fn raises_a_low_limit_and_keeps_a_high_one() -> nix::Result<()> {
    let (_, hard) = getrlimit(RLIMIT_NOFILE)?;
    let raised = hard.min(10_240);
    assert_eq!(raised_from(256)?, raised, "macOS starts apps with 256");

    let higher = hard.min(20_000);
    assert_eq!(raised_from(higher)?, higher, "it never lowers the limit");
    Ok(())
}
