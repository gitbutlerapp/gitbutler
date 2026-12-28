//! Build and restart, for a client `cargo run` started from a checkout of this repository on
//! macOS or Linux, or the dev app `make but-gpui-app-dev` makes on macOS: build it again, from
//! this checkout or another worktree of it, and run the new binary in this process's place, so
//! `cargo run` and its terminal keep it, or the Dock keeps the dev app.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use parking_lot::Mutex;

/// The binary `cargo build` makes, as `Cargo.toml` names it.
const BIN: &str = "gitbutler-gpui";

/// The stories' window, built again from its own Rebuild button.
const STORIES_BIN: &str = "gitbutler-gpui-pantry";

/// The askpass helper that fetch and push run, which they look for beside [`BIN`].
const ASKPASS_BIN: &str = "gitbutler-git-askpass";

/// How many columns cargo's progress bar takes, its crates' names included: as wide as the
/// modal showing it.
const PROGRESS_WIDTH: u16 = 100;

/// `pid:json`: the process handing the tilings over, and them. Unlike the terminals' they're
/// small and hold nothing to take along, so they need no file, and a mismatch between two
/// worktrees' builds costs only them. Shells inherit it, so only the process it names as its
/// parent reads it.
#[cfg(unix)]
const TILINGS: &str = "GITBUTLER_GPUI_TILINGS";

/// The toolchain rustup uses whatever a checkout's `rust-toolchain.toml` says.
const RUSTUP_TOOLCHAIN: &str = "RUSTUP_TOOLCHAIN";

/// How this binary was built, to build it again. A global once the app starts, when `cargo
/// run` started it.
#[derive(Clone)]
pub struct Rebuild {
    cargo: Cargo,
    /// The checkout it was built from: the worktree's root.
    checkout: PathBuf,
    /// The repository's common Git folder, which outlives the checkout when that's deleted.
    common_dir: PathBuf,
    /// Which binary to build: the client's, or the stories' when they're what runs.
    bin: &'static str,
    /// The crate's folder within a checkout, `crates/but-gpui`.
    crate_dir: PathBuf,
    /// The build's profile, by the folder its binary is in: `debug` for `dev`.
    profile: Option<String>,
    /// The dev app this binary runs from, which the new build runs from too.
    dev_app: Option<DevApp>,
}

impl gpui::Global for Rebuild {}

/// The `cargo` to build with.
#[derive(Clone, Debug, PartialEq)]
enum Cargo {
    /// rustup's, which picks the toolchain the checkout it builds in asks for.
    Rustup(PathBuf),
    /// The one that ran this binary, as Nix's.
    Ran(PathBuf),
}

impl Cargo {
    /// `ran` is the `cargo` that ran this binary. rustup's names `toolchain`, the one it picked,
    /// to all it starts, and that would hold here after the checkout moves to another.
    fn new(ran: PathBuf, toolchain: Option<OsString>, home: Option<PathBuf>) -> Self {
        toolchain
            .and(home)
            .map(|home| home.join("bin/cargo"))
            .filter(|cargo| cargo.is_file())
            .map_or(Self::Ran(ran), Self::Rustup)
    }

    fn command(&self) -> Command {
        match self {
            Self::Rustup(cargo) => {
                let mut command = Command::new(cargo);
                command.env_remove(RUSTUP_TOOLCHAIN);
                command
            }
            Self::Ran(cargo) => Command::new(cargo),
        }
    }
}

/// A worktree of the repository to build from.
pub struct Source {
    pub dir: PathBuf,
    /// The branch it has checked out, without `refs/heads/`, unless its `HEAD` is detached.
    pub branch: Option<String>,
}

impl Rebuild {
    /// How to build this binary again, when `cargo run` started it from the checkout it was
    /// built from, or it runs from the dev app; `None` otherwise, as for an installed app or one
    /// the desktop app started. Windows locks a running binary, so a build couldn't replace it,
    /// and has no exec.
    pub fn detect() -> Option<Self> {
        let cargo = Cargo::new(
            PathBuf::from(std::env::var_os("CARGO")?),
            std::env::var_os(RUSTUP_TOOLCHAIN),
            std::env::var_os("CARGO_HOME").map(PathBuf::from),
        );
        let started_as = std::env::current_exe().ok()?;
        let dev_app = DevApp::of(&started_as);
        let manifest_dir = match dev_app {
            // Opened from the Dock, without cargo's variables: the checkout it was built in.
            Some(_) => PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            None => PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR")?),
        };
        if !cfg!(unix) || manifest_dir != Path::new(env!("CARGO_MANIFEST_DIR")) {
            return None;
        }
        let checkout = manifest_dir.ancestors().nth(2)?.to_owned();
        let crate_dir = manifest_dir.strip_prefix(&checkout).ok()?.to_owned();
        let common_dir = gix::open(&checkout).ok()?.common_dir().to_owned();
        // The binary in `target`, which the dev app's link points at.
        let exe = started_as.canonicalize().ok()?;
        let bin = match exe.file_stem().and_then(|stem| stem.to_str()) {
            Some(STORIES_BIN) => STORIES_BIN,
            _ => BIN,
        };
        Some(Self {
            cargo,
            checkout,
            common_dir,
            bin,
            crate_dir,
            profile: profile_of(&exe)?,
            dev_app,
        })
    }

    /// The checkout this binary was built from.
    pub fn checkout(&self) -> &Path {
        &self.checkout
    }

    /// Whether checkout `dir` has the client to build: it may be deleted without Git, or on a
    /// branch from before the client.
    pub fn builds_in(&self, dir: &Path) -> bool {
        dir.join(&self.crate_dir).join("Cargo.toml").is_file()
    }

    /// The repository's worktrees that have the client to build, the main one first.
    pub fn sources(&self) -> Result<Vec<Source>> {
        let repo = gix::open(&self.common_dir)?;
        let main = repo.main_repo()?;
        let linked =
            (repo.worktrees()?.into_iter()).filter_map(|worktree| worktree.into_repo().ok());
        Ok(std::iter::once(main)
            .chain(linked)
            .filter_map(|repo| {
                let dir = repo.workdir()?.to_owned();
                let branch = repo.head_name().ok().flatten();
                self.builds_in(&dir).then(|| Source {
                    dir,
                    branch: branch.map(|name| name.shorten().to_string()),
                })
            })
            .collect())
    }

    /// What `cargo build` is given, after `cargo`: this binary with the profile it was built
    /// with, its features, and the shaders compiled at runtime rather than with Xcode's tools.
    /// The client's askpass helper too, in the same build so it lands beside the binary, as cargo
    /// doesn't build a dependency's binaries and each worktree has a target folder of its own. The
    /// stories fetch and push nothing, so they build alone.
    pub fn args(&self) -> Vec<String> {
        let stories = self.bin == STORIES_BIN;
        let mut features = vec!["gpui_platform/runtime_shaders"];
        if cfg!(feature = "dev-script") {
            features.push("dev-script");
        }
        if stories {
            features.push("stories");
        }
        let mut args = vec!["build", "-p", "but-gpui"];
        if !stories {
            args.extend(["-p", "gitbutler-git"]);
        }
        args.extend(["--bin", self.bin]);
        if !stories {
            args.extend(["--bin", ASKPASS_BIN]);
        }
        args.push("--features");
        let mut args: Vec<String> = args.into_iter().map(str::to_owned).collect();
        args.push(features.join(","));
        match self.profile.as_deref() {
            None => {}
            Some("release") => args.push("--release".into()),
            Some(profile) => args.extend(["--profile".into(), profile.to_owned()]),
        }
        args
    }

    /// Start building the client in checkout `dir`, as `args` says, there and with its config.
    pub fn start(&self, dir: &Path) -> Result<Build> {
        let crate_dir = dir.join(&self.crate_dir);
        let mut cargo = self.cargo.command();
        cargo
            .args(self.args())
            .arg("--manifest-path")
            .arg(crate_dir.join("Cargo.toml"))
            // Its own output in JSON, for where it put the binary, and rustc's as it'd show,
            // coloured as in a terminal.
            .args([
                "--message-format",
                "json-render-diagnostics",
                "--color",
                "always",
            ])
            // Its progress bar too, which it draws only in a terminal unless told to.
            .args(["--config", "term.progress.when='always'", "--config"])
            .arg(format!("term.progress.width={PROGRESS_WIDTH}"))
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // A group of its own, with the compilers and linkers it starts, for Cancel to stop.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cargo, 0);
        let child = cargo.spawn().context("couldn't start cargo")?;
        Ok(Build {
            child: Arc::new(Mutex::new(child)),
            bin: self.bin,
            crate_dir,
            dev_app: self.dev_app.clone(),
        })
    }
}

/// The build profile of binary `exe`, by the folder cargo put it in: `None` for `dev`, whose
/// folder is `debug`.
fn profile_of(exe: &Path) -> Option<Option<String>> {
    Some(match exe.parent()?.file_name()?.to_str()? {
        "debug" => None,
        profile => Some(profile.to_owned()),
    })
}

/// The dev app's link, which a restart from the dev app gives the build it starts, for that
/// build to run from the dev app too, see [`run_from_dev_app`]. A build from a branch from
/// before the dev app ignores it and runs on its own, but hands it on to the builds it restarts
/// on, in the environment they inherit, so the first of those that knows it takes the app back.
#[cfg(unix)]
const DEV_APP: &str = "GITBUTLER_GPUI_DEV_APP";

/// The app bundle `make but-gpui-app-dev` makes, `GitButler GPUI Dev.app`, which runs a build
/// in `target` through a symlink in its `Contents/MacOS`. Run by that link's path, a binary
/// takes the bundle as its own, so the Dock and ⌘Tab show it as the app. The link points at
/// the build that last ran from it, which the next launch opens.
#[derive(Clone, Debug, PartialEq)]
pub struct DevApp {
    /// The symlink to the binary.
    link: PathBuf,
}

/// Run this binary from the dev app, when a restart from there started it, or a build it
/// started, from a branch from before the dev app: point the dev app at this binary and run it
/// again by the link, in this process, without `DEV_APP`, so nothing it starts, as its
/// terminals' shells, takes the dev app over. First thing in `main`, before anything that
/// running it again would lose or the window server would tie to this path. Returns only
/// when it doesn't, with why if it couldn't.
#[cfg(unix)]
pub fn run_from_dev_app() -> Result<()> {
    use std::os::unix::process::CommandExt as _;

    let Some(link) = std::env::var_os(DEV_APP) else {
        return Ok(());
    };
    let exe = std::env::current_exe()?.canonicalize()?;
    let dev_app = DevApp::taking_over(Path::new(&link), &exe)?;
    let err = Command::new(&dev_app.link)
        .args(std::env::args_os().skip(1))
        .env_remove(DEV_APP)
        .exec();
    Err(err).with_context(|| format!("couldn't run {}", dev_app.link.display()))
}

#[cfg(not(unix))]
pub fn run_from_dev_app() -> Result<()> {
    Ok(())
}

impl DevApp {
    /// The dev app whose link is `link`, pointed at binary `exe`, to run that from it.
    #[cfg(unix)]
    fn taking_over(link: &Path, exe: &Path) -> Result<DevApp> {
        let dev_app =
            DevApp::of(link).with_context(|| format!("{} isn't the dev app's", link.display()))?;
        (dev_app.link_to(exe))
            .with_context(|| format!("couldn't point the dev app at {}", exe.display()))?;
        Ok(dev_app)
    }

    /// The dev app that `exe`, the path this process was started by, is the link of.
    fn of(exe: &Path) -> Option<DevApp> {
        let is_link = exe.symlink_metadata().ok()?.is_symlink();
        (is_bundled(exe) && is_link).then(|| DevApp {
            link: exe.to_owned(),
        })
    }

    /// Point the link at `binary`, replacing it in one rename so that a launch meanwhile finds
    /// the old binary or the new one.
    #[cfg(unix)]
    fn link_to(&self, binary: &Path) -> std::io::Result<()> {
        let new = self.link.with_extension("new");
        // Left by a restart that stopped partway. When it can't go, making the link says why.
        _ = std::fs::remove_file(&new);
        std::os::unix::fs::symlink(binary, &new)?;
        std::fs::rename(&new, &self.link)
    }
}

/// Whether `exe` is the executable of a macOS app bundle, `<name>.app/Contents/MacOS/<exe>`,
/// which gives the app its name and icon.
pub fn is_bundled(exe: &Path) -> bool {
    let folders: Vec<_> = exe
        .ancestors()
        .skip(1)
        .take(3)
        .map(Path::file_name)
        .collect();
    let [Some(macos), Some(contents), Some(app)] = folders[..] else {
        return false;
    };
    cfg!(target_os = "macos")
        && macos == "MacOS"
        && contents == "Contents"
        && Path::new(app).extension() == Some("app".as_ref())
}

/// A `cargo build` under way.
#[derive(Clone)]
pub struct Build {
    child: Arc<Mutex<Child>>,
    bin: &'static str,
    crate_dir: PathBuf,
    dev_app: Option<DevApp>,
}

/// What cargo printed: a line, or its progress bar, which it draws again in place.
pub enum Printed {
    Line(String),
    Progress(String),
}

/// A binary a build made, to restart on.
pub struct Built {
    #[cfg_attr(not(unix), expect(dead_code))]
    exe: PathBuf,
    #[cfg_attr(not(unix), expect(dead_code))]
    crate_dir: PathBuf,
    #[cfg_attr(not(unix), expect(dead_code))]
    dev_app: Option<DevApp>,
}

impl Build {
    /// Wait for the build, giving `printed` what cargo prints as it prints it. Errs when it
    /// fails or is cancelled.
    pub fn finish(&self, printed: impl FnMut(Printed)) -> Result<Built> {
        let (stdout, stderr) = {
            let mut child = self.child.lock();
            (child.stdout.take(), child.stderr.take())
        };
        let (Some(stdout), Some(stderr)) = (stdout, stderr) else {
            bail!("the build's output was already read");
        };
        // Read beside the lines shown, or cargo would wait on a full pipe.
        let bin = self.bin;
        let exe = std::thread::spawn(move || built_binary(stdout, bin));
        read_printed(BufReader::new(stderr), printed)?;
        let exe = exe.join().ok().flatten();
        let status = self.child.lock().wait()?;
        if !status.success() {
            bail!("cargo build failed ({status})");
        }
        let exe = exe.context("cargo didn't say where it put the binary")?;
        Ok(Built {
            exe,
            crate_dir: self.crate_dir.clone(),
            dev_app: self.dev_app.clone(),
        })
    }

    /// Stop the build, and the compilers and linkers it started. Unless it's ending anyway,
    /// as when [`Build::finish`] waits for it.
    pub fn cancel(&self) {
        let Some(mut child) = self.child.try_lock() else {
            return;
        };
        // Once cargo has exited, what it started has too, and its group may be another's.
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        #[cfg(unix)]
        let stopped = match libc::pid_t::try_from(child.id()) {
            // SAFETY: `killpg` only sends a signal, and `start` made cargo the leader of
            // group `group`, which it still leads as it hasn't been waited for.
            Ok(group) => match unsafe { libc::killpg(group, libc::SIGKILL) } {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            },
            Err(_) => child.kill(),
        };
        #[cfg(not(unix))]
        let stopped = child.kill();
        if let Err(err) = stopped {
            tracing::debug!("couldn't stop the build: {err:#}");
        }
    }
}

/// Pass what `stderr` has to `printed` as it comes: a line at each `\n`, and the progress bar
/// at each `\r`, which takes the cursor back to draw it again. Waiting for a `\n` would hold
/// the bar back until the next line, as while the client itself compiles.
fn read_printed(mut stderr: impl BufRead, mut printed: impl FnMut(Printed)) -> Result<()> {
    let mut piece = Vec::new();
    loop {
        let available = stderr.fill_buf()?;
        if available.is_empty() {
            break;
        }
        let end = available.iter().position(|b| matches!(b, b'\n' | b'\r'));
        let taken = end.map_or(available.len(), |at| at + 1);
        piece.extend(available.iter().take(taken));
        let ended = end.and_then(|at| available.get(at).copied());
        stderr.consume(taken);
        let Some(ended) = ended else {
            continue;
        };
        let text = String::from_utf8_lossy(&piece).trim_end().to_owned();
        printed(match ended {
            b'\n' => Printed::Line(text),
            _ => Printed::Progress(text),
        });
        piece.clear();
    }
    if !piece.is_empty() {
        printed(Printed::Line(
            String::from_utf8_lossy(&piece).trim_end().to_owned(),
        ));
    }
    Ok(())
}

/// Binary `bin`, where cargo's JSON messages on `stdout` say it put it.
fn built_binary(stdout: impl Read, bin: &str) -> Option<PathBuf> {
    #[derive(serde::Deserialize)]
    struct Message {
        reason: String,
        target: Option<Target>,
        executable: Option<PathBuf>,
    }
    #[derive(serde::Deserialize)]
    struct Target {
        name: String,
    }
    let mut exe = None;
    for line in BufReader::new(stdout).lines() {
        let Ok(message) = serde_json::from_str::<Message>(&line.ok()?) else {
            continue;
        };
        if message.reason == "compiler-artifact"
            && message.target.is_some_and(|target| target.name == bin)
        {
            exe = message.executable.or(exe);
        }
    }
    exe
}

/// How long a new build has to take the terminals over, which it does before it opens its
/// window. One from before builds started this way never says it did.
#[cfg(unix)]
const TAKEN_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

impl Built {
    /// Start the new binary in this process's place, with this one's arguments and environment
    /// and `env` on top, handing it `terminals` and `tilings`, and exit once it has them. The manifest's folder is the one it was
    /// built from, as `cargo run` would have set it, so it offers Build and restart too. A process
    /// of its own, not this one by exec: macOS goes on drawing a window a process opens after
    /// exec and sending it clicks, but offers it no drags from other apps. `cargo run` ends with
    /// this process, so its terminal is back at its prompt while the new build writes on there.
    /// From the dev app, the new binary gets [`DEV_APP`], to run from the dev app too.
    /// Returns only when starting it fails.
    #[cfg(unix)]
    pub fn restart<T: serde::Serialize, L: serde::Serialize>(
        &self,
        terminals: Vec<(T, but_tty::Detached)>,
        tilings: &L,
        env: &[(&str, &str)],
    ) -> anyhow::Error {
        let mut new = Command::new(&self.exe);
        if let Some(dev_app) = &self.dev_app {
            new.env(DEV_APP, &dev_app.link);
        }
        new.args(std::env::args_os().skip(1))
            .envs(env.iter().copied())
            .env("CARGO_MANIFEST_DIR", &self.crate_dir)
            .env("CARGO_MANIFEST_PATH", self.crate_dir.join("Cargo.toml"))
            .env_remove(TILINGS);
        match serde_json::to_string(tilings) {
            Ok(json) => {
                new.env(TILINGS, format!("{}:{json}", std::process::id()));
            }
            Err(err) => tracing::error!("couldn't hand the tilings over: {err:#}"),
        }
        // With none to hand over, as from the stories, there's nothing for the new build to take
        // and so nothing to wait for: this one exits as soon as that one starts.
        let handing = (!terminals.is_empty())
            .then(|| but_tty::hand_over(terminals, &mut new))
            .transpose()
            .inspect_err(|err| tracing::error!("couldn't hand the terminals over: {err:#}"))
            .ok()
            .flatten();
        close_on_exec(handing.as_ref().map_or(&[], |handing| &handing.keep));
        if let Err(err) = new.spawn() {
            let err = anyhow::Error::from(err);
            return err.context(format!("couldn't start {}", self.exe.display()));
        }
        if let Some(handing) = handing
            && !handing.wait_taken(TAKEN_WITHIN)
        {
            tracing::error!("the new build didn't take the terminals over");
        }
        super::logs::flush();
        std::process::exit(0)
    }

    #[cfg(not(unix))]
    pub fn restart(&self) -> anyhow::Error {
        anyhow::anyhow!("restarting in place needs exec")
    }
}

/// The tilings the process this one takes over from handed over. Before [`but_tty::handed`],
/// which lets that process exit, leaving this one with another parent.
#[cfg(unix)]
pub fn handed_tilings<L: serde::de::DeserializeOwned>() -> Option<L> {
    let handed = std::env::var(TILINGS).ok()?;
    tilings_from(&handed, std::os::unix::process::parent_id())
}

/// What `handed`, as [`TILINGS`] says it, lists for a process whose parent is `parent`: nothing
/// when it's another's.
#[cfg(unix)]
fn tilings_from<L: serde::de::DeserializeOwned>(handed: &str, parent: u32) -> Option<L> {
    let (pid, json) = handed.split_once(':')?;
    if pid.parse() != Ok(parent) {
        return None;
    }
    (serde_json::from_str(json))
        .inspect_err(|err| tracing::error!("couldn't read the tilings handed over: {err:#}"))
        .ok()
}

/// Mark the files this process has open, past stdin, stdout and stderr, to close in the new
/// binary it starts, but for `keep`, which that takes along. Rust opens its own so, but not every framework does: Metal
/// keeps its shader caches open without, so each restart carried four more into the next
/// process, until a burst of reads hit the limit on open files and whatever opened one next
/// failed.
#[cfg(unix)]
fn close_on_exec(keep: &[std::os::fd::RawFd]) {
    let dir = match cfg!(target_os = "macos") {
        true => "/dev/fd",
        false => "/proc/self/fd",
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    // Listed first, as reading the folder holds a descriptor of its own.
    let open: Vec<libc::c_int> = entries
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|fd| *fd > 2)
        .collect();
    for fd in open {
        // SAFETY: `F_GETFD` and `F_SETFD` only read and set a descriptor's flags, and one
        // closed since it was listed, as the folder's own, makes them fail and change nothing.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                let flags = match keep.contains(&fd) {
                    true => flags & !libc::FD_CLOEXEC,
                    false => flags | libc::FD_CLOEXEC,
                };
                libc::fcntl(fd, libc::F_SETFD, flags);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Cargo, Printed, RUSTUP_TOOLCHAIN, built_binary, read_printed};

    #[test]
    fn a_rebuild_leaves_the_toolchain_to_the_checkout() {
        let home = tempfile::tempdir().unwrap();
        let rustup = home.path().join("bin/cargo");
        std::fs::create_dir(home.path().join("bin")).unwrap();
        std::fs::write(&rustup, "").unwrap();
        let ran = std::path::PathBuf::from("/toolchains/1.98/bin/cargo");
        let home = Some(home.path().to_owned());

        let cargo = Cargo::new(ran.clone(), Some("1.98".into()), home.clone());
        assert_eq!(cargo, Cargo::Rustup(rustup));
        assert!(
            (cargo.command().get_envs())
                .any(|(name, value)| name == RUSTUP_TOOLCHAIN && value.is_none()),
            "the toolchain that ran this binary isn't passed on"
        );

        assert_eq!(
            Cargo::new(ran.clone(), None, home),
            Cargo::Ran(ran.clone()),
            "without rustup, the cargo that ran it is the only one known to work"
        );
        assert_eq!(
            Cargo::new(ran.clone(), Some("1.98".into()), None),
            Cargo::Ran(ran)
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_restart_takes_no_file_along_that_was_opened_to_stay_open() {
        use std::os::fd::AsRawFd as _;
        let file = tempfile::tempfile().unwrap();
        let fd = file.as_raw_fd();
        // SAFETY: only the flags of `file`'s descriptor change, which it keeps open throughout.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        // SAFETY: as above, opened to stay open across an exec, as Metal opens its caches.
        unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) };
        super::close_on_exec(&[]);
        // SAFETY: as above.
        let after = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert!(
            after & libc::FD_CLOEXEC != 0,
            "it closes as the new binary starts rather than staying open in it"
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_restart_takes_along_what_it_is_told_to_keep() {
        use std::os::fd::AsRawFd as _;
        let file = tempfile::tempfile().unwrap();
        let fd = file.as_raw_fd();
        super::close_on_exec(&[fd]);
        // SAFETY: only reads the flags of `file`'s descriptor, which it keeps open throughout.
        let after = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert!(
            after & libc::FD_CLOEXEC == 0,
            "it stays open in the new binary, though Rust opened it to close"
        );
    }

    #[test]
    #[cfg(unix)]
    fn tilings_are_read_from_the_process_that_handed_them_over() {
        let tilings: Option<Vec<u32>> = super::tilings_from("42:[1,2]", 42);
        assert_eq!(tilings, Some(Vec::from([1, 2])));
    }

    #[test]
    #[cfg(unix)]
    fn a_process_started_from_a_shell_leaves_the_tilings_it_inherited() {
        let tilings: Option<Vec<u32>> = super::tilings_from("42:[1,2]", 43);
        assert_eq!(tilings, None, "they were for the build the app started");
    }

    #[test]
    #[cfg(unix)]
    fn tilings_a_build_cant_read_cost_only_them() {
        let tilings: Option<Vec<u32>> = super::tilings_from("42:{\"other\":1}", 42);
        assert_eq!(tilings, None, "it starts without them");
    }

    /// Whether process `pid` is still running, as `kill -0` says.
    #[cfg(unix)]
    fn alive(pid: &str) -> bool {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    #[test]
    #[cfg(unix)]
    fn cancel_stops_what_cargo_started_too() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::time::{Duration, Instant};

        use super::Rebuild;

        let dir = tempfile::tempdir().unwrap();
        // A cargo that starts a compiler, as rustc, and says which, then waits for it.
        let cargo = dir.path().join("cargo");
        std::fs::write(&cargo, "#!/bin/sh\nsleep 60 &\necho $! > compiler\nwait\n").unwrap();
        std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
        let rebuild = Rebuild {
            cargo: Cargo::Ran(cargo),
            checkout: dir.path().to_owned(),
            common_dir: dir.path().join(".git"),
            bin: super::BIN,
            crate_dir: "crate".into(),
            profile: None,
            dev_app: None,
        };
        let build = rebuild.start(dir.path()).unwrap();
        let started = Instant::now();
        let compiler = loop {
            match std::fs::read_to_string(dir.path().join("compiler")) {
                Ok(pid) if pid.ends_with('\n') => break pid.trim().to_owned(),
                _ => assert!(started.elapsed() < Duration::from_secs(10), "cargo started"),
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(alive(&compiler), "the compiler runs while the build does");

        build.cancel();
        build.child.lock().wait().unwrap();
        let cancelled = Instant::now();
        while alive(&compiler) && cancelled.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !alive(&compiler),
            "cancelling stops the compiler cargo started, not only cargo"
        );
    }

    #[test]
    fn a_deleted_checkout_still_lists_the_worktrees_left() {
        use super::Rebuild;

        let dir = tempfile::tempdir().unwrap();
        let (main, linked) = (dir.path().join("main"), dir.path().join("linked"));
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap()
                .status;
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q", "main"]);
        std::fs::create_dir_all(main.join("crate")).unwrap();
        std::fs::write(main.join("crate/Cargo.toml"), "").unwrap();
        git(&["-C", "main", "add", "."]);
        git(&["-C", "main", "commit", "-qm", "client"]);
        git(&["-C", "main", "worktree", "add", "-q", "../linked"]);
        let rebuild = Rebuild {
            cargo: Cargo::Ran("cargo".into()),
            common_dir: gix::open(&linked).unwrap().common_dir().to_owned(),
            checkout: linked.clone(),
            bin: super::BIN,
            crate_dir: "crate".into(),
            profile: None,
            dev_app: None,
        };
        std::fs::remove_dir_all(&linked).unwrap();

        let sources: Vec<_> = (rebuild.sources().unwrap().into_iter())
            .map(|source| source.dir.canonicalize().unwrap())
            .collect();
        assert_eq!(
            sources,
            [main.canonicalize().unwrap()],
            "the main worktree is still there to build from, the deleted one isn't offered"
        );
    }

    /// A dev app in `dir`, its link pointing at a release build in `dir/target`, as `make
    /// but-gpui-app-dev` makes it: the app's link and the binary.
    #[cfg(target_os = "macos")]
    fn dev_app_in(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let release = dir.join("target/release");
        let macos = dir.join("GitButler GPUI Dev.app/Contents/MacOS");
        std::fs::create_dir_all(&release).unwrap();
        std::fs::create_dir_all(&macos).unwrap();
        let binary = release.join(super::BIN);
        std::fs::write(&binary, "").unwrap();
        let link = macos.join(super::BIN);
        std::os::unix::fs::symlink(&binary, &link).unwrap();
        (link, binary)
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn the_dev_app_builds_again_with_the_profile_of_the_binary_it_links_to() {
        let dir = tempfile::tempdir().unwrap();
        let (link, _) = dev_app_in(dir.path());
        assert!(
            super::DevApp::of(&link).is_some(),
            "it runs from the dev app"
        );
        assert_eq!(
            super::profile_of(&link.canonicalize().unwrap()),
            Some(Some("release".to_owned())),
            "the profile is the folder of the binary in `target`, not the bundle's `MacOS`"
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn the_binary_the_dev_app_links_to_doesnt_run_from_it_when_started_by_its_own_path() {
        let dir = tempfile::tempdir().unwrap();
        let (_, binary) = dev_app_in(dir.path());
        assert_eq!(super::DevApp::of(&binary), None, "as `cargo run` starts it");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn an_installed_app_isnt_the_dev_app() {
        let dir = tempfile::tempdir().unwrap();
        let macos = dir.path().join("GitButler.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        let exe = macos.join("gitbutler-tauri");
        std::fs::write(&exe, "").unwrap();
        assert_eq!(
            super::DevApp::of(&exe),
            None,
            "its binary is in the bundle, not a link to one in `target`"
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_build_a_restart_from_the_dev_app_started_takes_it_over() {
        let dir = tempfile::tempdir().unwrap();
        let (link, old) = dev_app_in(dir.path());
        let new = dir.path().join("worktree/target/release").join(super::BIN);
        std::fs::create_dir_all(new.parent().unwrap()).unwrap();
        std::fs::write(&new, "").unwrap();

        let dev_app = super::DevApp::taking_over(&link, &new).unwrap();

        assert_eq!(dev_app.link, link, "it runs again by the link");
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            new,
            "the next launch opens the build that ran last"
        );
        assert!(old.is_file(), "the old build stays where it was");
        assert!(
            !link.with_extension("new").exists(),
            "nothing is left beside the link"
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_path_that_isnt_the_dev_apps_link_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("somewhere");
        std::fs::write(&file, "kept").unwrap();
        let exe = dir.path().join(super::BIN);

        let taken = super::DevApp::taking_over(&file, &exe);

        assert!(taken.is_err(), "it isn't a link in an app bundle");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "kept");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn an_app_bundles_executable_is_bundled() {
        assert!(super::is_bundled(std::path::Path::new(
            "/Applications/GitButler.app/Contents/MacOS/gitbutler-tauri"
        )));
    }

    #[test]
    fn a_binary_in_target_isnt_bundled() {
        assert!(!super::is_bundled(std::path::Path::new(
            "/checkout/target/release/gitbutler-gpui"
        )));
    }

    #[test]
    fn the_build_makes_the_askpass_helper_too() {
        use super::Rebuild;

        let rebuild = Rebuild {
            cargo: Cargo::Ran("cargo".into()),
            checkout: "/checkout".into(),
            common_dir: "/checkout/.git".into(),
            bin: super::BIN,
            crate_dir: "crates/but-gpui".into(),
            profile: None,
            dev_app: None,
        };
        assert_eq!(
            rebuild.args()[..9],
            [
                "build",
                "-p",
                "but-gpui",
                "-p",
                "gitbutler-git",
                "--bin",
                "gitbutler-gpui",
                "--bin",
                "gitbutler-git-askpass",
            ],
            "fetch and push run the helper from beside the client, so the build puts it there too"
        );
    }

    #[test]
    fn the_stories_build_alone_with_their_feature() {
        let rebuild = super::Rebuild {
            cargo: Cargo::Ran("cargo".into()),
            checkout: "/checkout".into(),
            common_dir: "/checkout/.git".into(),
            bin: super::STORIES_BIN,
            crate_dir: "crates/but-gpui".into(),
            profile: None,
            dev_app: None,
        };
        let args = rebuild.args();
        assert_eq!(
            args[..6],
            [
                "build",
                "-p",
                "but-gpui",
                "--bin",
                "gitbutler-gpui-pantry",
                "--features"
            ],
            "the stories' binary alone, without the client's askpass helper"
        );
        assert!(
            args[6].split(',').any(|feature| feature == "stories"),
            "the stories' binary needs its feature to build"
        );
    }

    #[test]
    fn the_progress_bar_comes_at_each_carriage_return() {
        let stderr = "  Compiling a\n    Building [=> ] 1/2: b\r\x1b[K  Compiling b\nlast";
        let mut printed = Vec::new();
        read_printed(stderr.as_bytes(), |p| {
            printed.push(match p {
                Printed::Line(line) => format!("line {line}"),
                Printed::Progress(bar) => format!("bar {bar}"),
            })
        })
        .unwrap();
        assert_eq!(
            printed,
            [
                "line   Compiling a",
                "bar     Building [=> ] 1/2: b",
                "line \x1b[K  Compiling b",
                "line last",
            ],
            "a line ends at \\n, a drawing of the bar at \\r, and what's left at the end is a line"
        );
    }

    #[test]
    fn the_binary_is_where_cargo_says_it_put_the_client() {
        let messages = [
            r#"{"reason":"compiler-artifact","target":{"name":"but_gpui"},"executable":null}"#,
            "not json",
            r#"{"reason":"compiler-artifact","target":{"name":"gitbutler-gpui"},"executable":"/t/debug/gitbutler-gpui"}"#,
            r#"{"reason":"compiler-artifact","target":{"name":"other"},"executable":"/t/debug/other"}"#,
            r#"{"reason":"build-finished","success":true}"#,
        ]
        .join("\n");
        assert_eq!(
            built_binary(messages.as_bytes(), super::BIN),
            Some("/t/debug/gitbutler-gpui".into()),
            "only the client's artifact names the binary, and other lines are skipped"
        );
    }
}
