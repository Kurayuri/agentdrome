//! Executable identity belongs to the local registry. Neither a received
//! manifest nor an empty installed digest can create a distribution slot.
use super::bad;
use crate::{
    backend::Backend,
    builtin::{Builtin, Handler},
};
use agentdrome_contracts::{Effect, ExecutionKind, Fault, Manifest, Outcome, PluginSource};
use ring::digest::{Context, SHA256};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

/// Constructed by the release layer using the inventory linked into the host.
/// No deserialization path from user settings or a plugin response.
pub struct Bundled {
    pub(super) program: Program,
    pub(super) manifest: Manifest,
}

impl Bundled {
    pub fn process_v1(exe: PathBuf, sha256: String, manifest: Manifest) -> Outcome<Self> {
        if !valid_digest(&sha256) {
            return Err(bad("Invalid distribution digest"));
        }
        Ok(Self {
            program: Program::ProcessV1 { exe, sha256 },
            manifest,
        })
    }

    /// A linked function pointer can only be supplied by the distribution.
    /// This execution path has no services, ambient permissions or writes.
    pub fn builtin(manifest: Manifest, handler: Handler) -> Outcome<Self> {
        super::verify(&manifest)?;
        if !manifest.permissions.is_empty()
            || !manifest.requires.is_empty()
            || manifest
                .capabilities
                .iter()
                .any(|cap| cap.effect != Effect::Read)
        {
            return Err(bad(
                "Builtin handlers must be independent read-only computations",
            ));
        }
        Ok(Self {
            program: Program::Builtin(Builtin::new(handler)),
            manifest,
        })
    }

    #[cfg(test)]
    pub(crate) fn fixture(exe: PathBuf, manifest: Manifest) -> Self {
        let sha256 = digest(&exe).unwrap();
        Self::process_v1(exe, sha256, manifest).unwrap()
    }
}

#[derive(Clone)]
pub(super) enum Program {
    ProcessV1 {
        exe: PathBuf,
        sha256: String,
    },
    Builtin(Builtin),
    #[cfg(target_os = "linux")]
    Cordis(crate::CordisPlugin),
}

fn valid_digest(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|v| v.is_ascii_digit() || (b'a'..=b'f').contains(&v))
}

fn unavailable() -> Fault {
    Fault::new(
        "plugin_unavailable",
        "Executable is missing or changed. Restore the identical version.",
    )
}

fn open(exe: &Path) -> Outcome<File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    if !fs::symlink_metadata(exe).is_ok_and(|m| m.is_file()) {
        return Err(unavailable());
    }
    let f = options.open(exe).map_err(|_| unavailable())?;
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return Err(unavailable());
    }
    Ok(f)
}

fn hash(file: &mut File) -> Outcome<String> {
    let mut digest = Context::new(&SHA256);
    let mut buf = vec![0; 128 * 1024];
    loop {
        let len = file.read(&mut buf).map_err(|_| unavailable())?;
        if len == 0 {
            return Ok(hex::encode(digest.finish().as_ref()));
        }
        digest.update(&buf[..len]);
    }
}

pub(super) fn digest(exe: &Path) -> Outcome<String> {
    hash(&mut open(exe)?)
}

impl Program {
    pub(super) fn kind(&self) -> ExecutionKind {
        match self {
            Self::ProcessV1 { .. } => ExecutionKind::ProcessV1,
            Self::Builtin(_) => ExecutionKind::Builtin,
            #[cfg(target_os = "linux")]
            Self::Cordis(_) => ExecutionKind::Cordis,
        }
    }

    pub(super) fn installed(home: &Path, digest: &str) -> Self {
        // Quarantine damaged legacy entries without resolving their content
        // as a path or taking unrelated plugins offline.
        let exe = if valid_digest(digest) {
            super::release::installed(home, digest)
        } else {
            PathBuf::new()
        };
        Self::ProcessV1 {
            exe,
            sha256: digest.to_owned(),
        }
    }

    pub(super) fn verify(&self, source: PluginSource) -> Outcome<Verified> {
        let (exe, sha256) = match self {
            #[cfg(target_os = "linux")]
            Self::Cordis(script) => {
                // A script is never an executable discovered through v1. The
                // supervisor snapshots the checked bytes again before import.
                if source != PluginSource::Installed
                    || !valid_digest(&script.sha256)
                    || !script.entry.is_absolute()
                    || script.entry.extension().is_none_or(|ext| ext != "mjs")
                {
                    return Err(unavailable());
                }
                let mut file = open(&script.entry)?;
                if file.metadata().map_err(|_| unavailable())?.len() > 8 * 1024 * 1024
                    || hash(&mut file)? != script.sha256
                {
                    return Err(unavailable());
                }
                return Ok(Verified::Cordis(script.clone()));
            }
            Self::ProcessV1 { exe, sha256 } => (exe, sha256),
            Self::Builtin(code) if source == PluginSource::Distribution => {
                return Ok(Verified::Builtin(code.clone()));
            }
            Self::Builtin(_) => {
                return Err(Fault::new("plugin_unavailable", "Invalid builtin source"));
            }
        };
        if !valid_digest(sha256) {
            return Err(unavailable());
        }
        let mut file = open(exe)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if file
                .metadata()
                .map_err(|_| unavailable())?
                .permissions()
                .mode()
                & 0o111
                == 0
            {
                return Err(unavailable());
            }
        }
        if hash(&mut file)? != *sha256 {
            return Err(unavailable());
        }
        // Pin the checked native executable across a directory rename. A
        // script interpreter needs the original script path after exec.
        #[cfg(target_os = "linux")]
        if source == PluginSource::Distribution {
            use std::os::unix::{fs::FileExt, io::AsRawFd};
            let mut magic = [0u8; 4];
            if file.read_exact_at(&mut magic, 0).is_ok() && magic == *b"\x7fELF" {
                return Ok(Verified::ProcessV1 {
                    exe: format!("/proc/self/fd/{}", file.as_raw_fd()).into(),
                    _file: file,
                });
            }
            #[cfg(not(test))]
            return Err(unavailable());
        }
        Ok(Verified::ProcessV1 {
            exe: exe.clone(),
            _file: file,
        })
    }
}

pub(crate) enum Verified {
    ProcessV1 {
        exe: PathBuf,
        _file: File,
    },
    Builtin(Builtin),
    #[cfg(target_os = "linux")]
    Cordis(crate::CordisPlugin),
}

impl Verified {
    pub(crate) fn check(&self, capability: &str) -> Outcome<()> {
        match self {
            Self::ProcessV1 { .. } => Ok(()),
            Self::Builtin(code) => code.check(capability),
            #[cfg(target_os = "linux")]
            Self::Cordis(_) => Ok(()),
        }
    }

    pub(crate) fn backend(&self) -> Outcome<Backend<'_>> {
        match self {
            Self::ProcessV1 { exe, .. } => Ok(Backend::ProcessV1(exe)),
            Self::Builtin(code) => Ok(Backend::Builtin(code)),
            #[cfg(target_os = "linux")]
            Self::Cordis(_) => Err(bad("Cordis requires an approved static manifest")),
        }
    }
}
