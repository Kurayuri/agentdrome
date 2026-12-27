//! An explicit native executable, a fixed command vocabulary and private pipes.
//! The application, not Agentdrome, owns the profile and its login material.
use crate::cli_help;
use agentdrome_native_spec::Adapter;
use anyhow::{Context as _, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{Read, pipe},
    path::{Component, Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};

const MAX_OUTPUT: u64 = 1024 * 1024;

enum Capture {
    Stdout,
    Help,
}

fn local(path: &Path) -> bool {
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(Component::Prefix(p)) if
         matches!(p.kind(), std::path::Prefix::Disk(_)))
    {
        return false;
    }
    path.is_absolute() && !path.components().any(|c| c == Component::ParentDir)
}

fn native_image(file: &Path) -> Result<fs::Metadata> {
    let meta = fs::metadata(file)?;
    ensure!(meta.is_file(), "invalid client");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode();
        ensure!(
            mode & 0o111 != 0 && mode & 0o002 == 0,
            "invalid client permissions"
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            fs::symlink_metadata(file)?.file_attributes() & 0x400 == 0,
            "invalid client path"
        );
    }
    // Avoid script handlers and PATH-dependent wrappers, in particular .cmd.
    let mut magic = [0u8; 4];
    fs::File::open(file)?.read_exact(&mut magic)?;
    #[cfg(windows)]
    ensure!(magic.starts_with(b"MZ"), "expected a Windows executable");
    #[cfg(target_os = "macos")]
    ensure!(
        matches!(
            u32::from_be_bytes(magic),
            0xcffaedfe | 0xfeedfacf | 0xcafebabe | 0xbebafeca | 0xcafebabf | 0xbfbafeca
        ),
        "expected a Mach-O executable"
    );
    #[cfg(target_os = "linux")]
    ensure!(&magic == b"\x7fELF", "expected a native executable");
    Ok(meta)
}

/// Own exactly one child, including on timeout and malformed output. No PID
/// lookup, global daemon management, or connection to a pre-existing process.
struct Owned(Child);

impl Drop for Owned {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub struct Cli {
    spec: &'static Adapter,
    binary: PathBuf,
    profile: Option<PathBuf>,
    pub(super) revision: String,
}

impl Cli {
    pub(super) fn configured(spec: &'static Adapter) -> Result<Self> {
        let binary = PathBuf::from(env::var_os(spec.binary_env).context("client not selected")?);
        let name = format!("{}{}", spec.program, env::consts::EXE_SUFFIX);
        ensure!(
            local(&binary)
                && binary
                    .file_name()
                    .is_some_and(|v| v.eq_ignore_ascii_case(&name)),
            "invalid client path"
        );
        let meta = native_image(&binary)?;
        let profile = env::var_os(spec.override_env)
            .or_else(|| env::var_os(spec.home_env))
            .map(PathBuf::from);
        if let Some(home) = profile.as_ref() {
            ensure!(local(home) && home.is_dir(), "invalid selected profile");
        }
        // Only a change detector for the confirmation, not code signing.
        let mut revision = Sha256::new();
        revision.update(binary.as_os_str().as_encoded_bytes());
        revision.update([0]);
        if let Some(path) = &profile {
            revision.update(path.as_os_str().as_encoded_bytes());
        }
        // Default profiles and OS-specific storage can also depend on these
        // roots when the client owns the actual profile lookup.
        for key in [
            "HOME",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "XDG_CONFIG_HOME",
        ] {
            revision.update([0]);
            if let Some(path) = env::var_os(key) {
                revision.update(path.as_encoded_bytes());
            }
        }
        revision.update(meta.len().to_be_bytes());
        revision.update(
            meta.modified()?
                .duration_since(UNIX_EPOCH)?
                .as_nanos()
                .to_be_bytes(),
        );
        Ok(Self {
            spec,
            binary,
            profile,
            revision: format!("{:x}", revision.finalize()),
        })
    }

    fn command(&self, args: &[&'static str]) -> Result<Command> {
        ensure!(
            Self::configured(self.spec)?.revision == self.revision,
            "client changed"
        );
        let mut command = Command::new(&self.binary);
        // Avoid loading project-local configuration from the caller's cwd.
        command.current_dir(self.binary.parent().context("invalid client directory")?);
        command.env_clear();
        for key in [
            "HOME",
            "USER",
            "LANG",
            "LOGNAME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "TMPDIR",
            "SystemRoot",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "TEMP",
            "TMP",
            "HTTPS_PROXY",
            "https_proxy",
            "NO_PROXY",
            "no_proxy",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
        ] {
            if let Some(value) = env::var_os(key) {
                command.env(key, value);
            }
        }
        if let Some(home) = self.profile.as_ref() {
            command.env(self.spec.home_env, home);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        command
            .args(args)
            .stdin(Stdio::piped())
            .stderr(Stdio::null());
        Ok(command)
    }

    /// Keep blocking pipe operations off the deadline owner. Closing both
    /// ends tells a stdio server to exit. A slow reader cannot block cleanup.
    fn exchange<T: Send + 'static>(
        mut child: Owned,
        deadline: Instant,
        task: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<(T, Option<ExitStatus>)> {
        let (tx, rx) = mpsc::sync_channel(1);
        thread::Builder::new().spawn(move || {
            let _ = tx.send(task());
        })?;
        let value = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))??;
        let grace = deadline.min(Instant::now() + Duration::from_millis(500));
        loop {
            if let Some(status) = child.0.try_wait()? {
                return Ok((value, Some(status)));
            }
            if Instant::now() >= grace {
                return Ok((value, None));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn output(
        &self,
        args: &[&'static str],
        seconds: u64,
        capture: Capture,
    ) -> Result<(Vec<u8>, ExitStatus)> {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        let (output, writer) = pipe()?;
        let mut child = {
            let mut command = self.command(args)?;
            // Some clients write help to stderr. Give both help streams one
            // bounded reader, never mix diagnostics into a normal result.
            if matches!(capture, Capture::Help) {
                command.stderr(writer.try_clone()?);
            }
            Owned(command.stdout(writer).spawn()?)
        }; // Drop the parent's copies of the writers before waiting for EOF.
        drop(child.0.stdin.take());
        let (bytes, status) = Self::exchange(child, deadline, move || {
            let mut bytes = Vec::new();
            output.take(MAX_OUTPUT + 1).read_to_end(&mut bytes)?;
            ensure!(bytes.len() as u64 <= MAX_OUTPUT, "client output too large");
            Ok(bytes)
        })?;
        Ok((bytes, status.context("client unavailable")?))
    }

    pub fn success(&self, args: &[&'static str], seconds: u64) -> Result<Vec<u8>> {
        let (bytes, status) = self.output(args, seconds, Capture::Stdout)?;
        ensure!(status.success(), "client command failed");
        Ok(bytes)
    }

    pub fn status(&self, args: &[&'static str]) -> Option<i32> {
        self.output(args, 4, Capture::Stdout).ok()?.1.code()
    }

    fn help(&self, args: &[&'static str]) -> Option<Vec<u8>> {
        let (text, status) = self.output(args, 2, Capture::Help).ok()?;
        status.success().then_some(text)
    }

    /// Older CLIs can mistake an unknown command for a prompt. Verify the
    /// command in root help before even asking for subcommand help.
    pub fn supports(&self, command: &'static str, flag: &str) -> bool {
        self.help(&["--help"])
            .is_some_and(|root| cli_help::lists(&root, self.spec.program, command))
            && self
                .help(&[command, "--help"])
                .is_some_and(|options| cli_help::offers(&options, self.spec.program, command, flag))
    }

    pub fn stdio<T: Send + 'static>(
        &self,
        args: &[&'static str],
        task: impl FnOnce(ChildStdin, ChildStdout) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let deadline = Instant::now() + Duration::from_secs(16);
        let mut child = Owned(self.command(args)?.stdout(Stdio::piped()).spawn()?);
        let input = child.0.stdin.take().context("missing stdin")?;
        let output = child.0.stdout.take().context("missing stdout")?;
        let (value, status) = Self::exchange(child, deadline, move || task(input, output))?;
        ensure!(
            status.is_none_or(|s| s.success()),
            "client exited unexpectedly"
        );
        Ok(value)
    }
}
