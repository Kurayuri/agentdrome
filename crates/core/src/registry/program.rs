//! Executable identity belongs to the local registry. Neither a received
//! manifest nor an empty installed digest can create a distribution slot.
use super::bad;
use crate::backend::Backend;
use agentdrome_contracts::{Fault, Manifest, Outcome, PluginSource};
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
            program: Program { exe, sha256 },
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
pub(super) struct Program {
    pub(super) exe: PathBuf,
    pub(super) sha256: String,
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
    pub(super) fn installed(home: &Path, digest: &str) -> Self {
        // Quarantine damaged legacy entries without resolving their content
        // as a path or taking unrelated plugins offline.
        let exe = if valid_digest(digest) {
            super::release::installed(home, digest)
        } else {
            PathBuf::new()
        };
        Self {
            exe,
            sha256: digest.to_owned(),
        }
    }

    pub(super) fn verify(&self, source: PluginSource) -> Outcome<Verified> {
        if !valid_digest(&self.sha256) {
            return Err(unavailable());
        }
        let mut file = open(&self.exe)?;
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
        if hash(&mut file)? != self.sha256 {
            return Err(unavailable());
        }
        // Pin the checked native executable across a directory rename. A
        // script interpreter needs the original script path after exec.
        #[cfg(target_os = "linux")]
        if source == PluginSource::Distribution {
            use std::os::unix::{fs::FileExt, io::AsRawFd};
            let mut magic = [0u8; 4];
            if file.read_exact_at(&mut magic, 0).is_ok() && magic == *b"\x7fELF" {
                return Ok(Verified {
                    exe: format!("/proc/self/fd/{}", file.as_raw_fd()).into(),
                    _file: file,
                });
            }
            #[cfg(not(test))]
            return Err(unavailable());
        }
        #[cfg(not(target_os = "linux"))]
        let _ = source;
        Ok(Verified {
            exe: self.exe.clone(),
            _file: file,
        })
    }
}

pub(crate) struct Verified {
    exe: PathBuf,
    _file: File,
}

impl Verified {
    pub(crate) fn backend(&self) -> Backend<'_> {
        Backend::ProcessV1(&self.exe)
    }
}
