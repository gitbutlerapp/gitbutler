//! A [Tokio](https://tokio.rs)-based Git executor implementation.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use std::{collections::HashMap, path::Path, process::Stdio};

use gix::bstr::ByteSlice;
use tokio::{io::AsyncWriteExt as _, process::Command};

#[cfg(unix)]
pub use self::unix::TokioAskpassServer;
#[cfg(windows)]
pub use self::windows::TokioAskpassServer;

/// A Git executor implementation using the `git` command-line tool
/// via [`tokio::process::Command`].
#[derive(Default)]
pub struct TokioExecutor {
    /// Let Git write to this process's stderr, where it shows its progress if that is a terminal.
    /// The stderr returned is then empty.
    pub inherit_stderr: bool,
}

#[expect(unsafe_code)]
unsafe impl super::GitExecutor for TokioExecutor {
    type Error = std::io::Error;
    type ServerHandle = TokioAskpassServer;

    async fn execute_raw<P: AsRef<Path>>(
        &self,
        args: &[&str],
        cwd: P,
        envs: Option<HashMap<String, String>>,
        stdin: Option<&[u8]>,
    ) -> Result<(usize, String, String), Self::Error> {
        let git_exe = gix::path::env::exe_invocation();
        let mut cmd = Command::new(git_exe);

        cmd.kill_on_drop(true);
        cmd.current_dir(cwd);

        cmd.args(args);

        #[cfg(windows)]
        if !self.inherit_stderr {
            // On windows, CLI applications that aren't the `windows` subsystem
            // will create and show a console window that pops up next to the
            // main application window when run. We disable this behavior when
            // running `git.exe` by setting the `CREATE_NO_WINDOW` flag.
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }

        if let Some(envs) = envs {
            #[cfg(not(windows))]
            cmd.envs(envs);

            // On Windows, we have to escape backslashes in
            // environment variable values. Not sure why.
            #[cfg(windows)]
            {
                cmd.envs(envs.iter().map(|(k, v)| {
                    let v = v.replace('\\', "\\\\");
                    (k, v)
                }));
            }
        }

        cmd.stdout(Stdio::piped());
        cmd.stderr(match self.inherit_stderr {
            true => Stdio::inherit(),
            false => Stdio::piped(),
        });
        if stdin.is_some() {
            cmd.stdin(Stdio::piped());
        }
        let mut child = cmd.spawn()?;
        let child_stdin = child.stdin.take();
        // Write and read at the same time, so neither pipe fills up while the other side waits.
        let (written, output) = tokio::join!(
            async move {
                if let (Some(mut child_stdin), Some(input)) = (child_stdin, stdin) {
                    child_stdin.write_all(input).await?;
                    child_stdin.shutdown().await?;
                }
                std::io::Result::Ok(())
            },
            child.wait_with_output()
        );
        let output = output?;
        // A command that failed early may not have read its input; its own error is the one to
        // report.
        if output.status.success() {
            written?;
        }

        debug_log_sanitised_git_cmd(&mut cmd);

        if !output.status.success() {
            tracing::error!(
                ?cmd,
                stdout = output.stdout.as_bstr().to_string(),
                stderr = output.stderr.as_bstr().to_string(),
                "Git invocation failed"
            );
        }

        Ok((
            output.status.code().unwrap_or(127) as usize,
            String::from_utf8_lossy(&output.stdout).trim().into(),
            String::from_utf8_lossy(&output.stderr).trim().into(),
        ))
    }

    async unsafe fn create_askpass_server(&self) -> Result<Self::ServerHandle, Self::Error> {
        #[cfg(unix)]
        {
            Self::ServerHandle::new().await
        }
        #[cfg(windows)]
        {
            Self::ServerHandle::new()
        }
    }

    async fn stat<P: AsRef<Path>>(&self, path: P) -> Result<super::FileStat, Self::Error> {
        #[cfg(unix)]
        {
            self::unix::stat(path).await
        }
        #[cfg(windows)]
        {
            self::windows::stat(path).await
        }
    }
}

fn debug_log_sanitised_git_cmd(cmd: &mut Command) {
    cmd.env_remove("GITBUTLER_ASKPASS_SECRET")
        .env_remove("GITBUTLER_ASKPASS_PIPE")
        .env_remove("SSH_ASKPASS");
    tracing::debug!(?cmd, "sanitised Git invocation");
}
