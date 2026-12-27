//! An explicit native executable, a fixed command vocabulary and private pipes.
//! The application, not Agentdrome, owns the profile and its login material.
use agentdrome_native_spec::Adapter;
use anyhow::{Context as _, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::Read,
    path::{Component, Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};

const MAX_OUTPUT: u64 = 1024 * 1024;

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

    fn child(&self, args: &[&'static str]) -> Result<Owned> {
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
        Ok(Owned(
            command
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?,
        ))
    }

    /// Keep blocking pipe operations off the deadline owner. Closing both
    /// ends tells a stdio server to exit. A slow reader cannot block cleanup.
    fn exchange<T: Send + 'static>(
        &self,
        args: &[&'static str],
        seconds: u64,
        task: impl FnOnce(ChildStdin, ChildStdout) -> Result<T> + Send + 'static,
    ) -> Result<(T, Option<ExitStatus>)> {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        let mut child = self.child(args)?;
        let input = child.0.stdin.take().context("missing stdin")?;
        let output = child.0.stdout.take().context("missing stdout")?;
        let (tx, rx) = mpsc::sync_channel(1);
        thread::Builder::new().spawn(move || {
            let _ = tx.send(task(input, output));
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

    fn output(&self, args: &[&'static str], seconds: u64) -> Result<(Vec<u8>, ExitStatus)> {
        let (bytes, status) = self.exchange(args, seconds, |input, output| {
            drop(input);
            let mut bytes = Vec::new();
            output.take(MAX_OUTPUT + 1).read_to_end(&mut bytes)?;
            ensure!(bytes.len() as u64 <= MAX_OUTPUT, "client output too large");
            Ok(bytes)
        })?;
        Ok((bytes, status.context("client unavailable")?))
    }

    pub fn success(&self, args: &[&'static str], seconds: u64) -> Result<Vec<u8>> {
        let (bytes, status) = self.output(args, seconds)?;
        ensure!(status.success(), "client command failed");
        Ok(bytes)
    }

    pub fn status(&self, args: &[&'static str]) -> Option<i32> {
        self.output(args, 4).ok()?.1.code()
    }

    /// Older CLIs can mistake an unknown command for a prompt. Verify the
    /// command in root help before even asking for subcommand help.
    pub fn supports(&self, command: &'static str, flag: &str) -> bool {
        let Ok(help) = self.success(&["--help"], 2) else {
            return false;
        };
        let listed = String::from_utf8_lossy(&help).lines().any(|line| {
            let mut words = line.split_whitespace();
            match words.next() {
                Some(prefix) if prefix == self.spec.program => words.next() == Some(command),
                first => first == Some(command),
            }
        });
        if !listed {
            return false;
        }
        let Ok(options) = self.success(&[command, "--help"], 2) else {
            return false;
        };
        let options = String::from_utf8_lossy(&options);
        if options.to_ascii_lowercase().contains("unknown subcommand") {
            return false;
        }
        options.lines().any(|line| {
            if flag.starts_with('-') {
                line.split_whitespace()
                    .take_while(|part| part.starts_with('-'))
                    .any(|part| part.trim_end_matches(',') == flag)
            } else {
                line.split_whitespace().next() == Some(flag)
            }
        })
    }

    pub fn stdio<T: Send + 'static>(
        &self,
        args: &[&'static str],
        task: impl FnOnce(ChildStdin, ChildStdout) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (value, status) = self.exchange(args, 16, task)?;
        ensure!(
            status.is_none_or(|s| s.success()),
            "client exited unexpectedly"
        );
        Ok(value)
    }
}
