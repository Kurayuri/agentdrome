//! Keep the selected directory pinned throughout the review. Never follow an
//! intermediate link or a nested mount, even if an entry changes during I/O.
mod seal;
use super::{
    Inventory, MAX_PACKAGE_BYTES, PackageCandidate, PackageManifest, ROOT, invalid, limit, mismatch,
};
use agentdrome_contracts::{Fault, Outcome};
use rustix::{
    fs::{self, Dir, Mode, OFlags, ResolveFlags},
    io::Errno,
    process::geteuid,
};
pub(crate) use seal::PackageSeal;
use std::{
    collections::BTreeMap,
    fs::{File, Metadata},
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path},
};

const LOCAL: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);
const DIR: OFlags = OFlags::DIRECTORY
    .union(OFlags::CLOEXEC)
    .union(OFlags::RDONLY);

fn access(error: Errno) -> Fault {
    match error {
        Errno::NOSYS => Fault::new(
            "package_filesystem_unsupported",
            "Secure package paths require Linux openat2. Update the kernel and retry.",
        ),
        Errno::EXIST => Fault::new("conflict", "Package staging path already exists"),
        _ => invalid("Expected an accessible package without links or nested mounts"),
    }
}

fn storage(_: std::io::Error) -> Fault {
    Fault::new("storage_error", "Cannot read or stage package contents")
}

fn trusted(meta: &Metadata) -> bool {
    (meta.uid() == 0 || meta.uid() == geteuid().as_raw()) && meta.mode() & 0o6022 == 0
}

fn private(meta: &Metadata) -> bool {
    meta.uid() == geteuid().as_raw() && meta.mode() & 0o7077 == 0
}

fn stamp(meta: &Metadata) -> (u64, u64, u64, i64, i64) {
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.ctime(),
        meta.ctime_nsec(),
    )
}

fn child(parent: &File, path: &str, flags: OFlags) -> Outcome<File> {
    fs::openat2(parent, path, flags | OFlags::CLOEXEC, Mode::empty(), LOCAL)
        .map(File::from)
        .map_err(access)
}

pub(super) struct Source(File);

impl Source {
    pub fn open(root: &Path) -> Outcome<Self> {
        if root.as_os_str().is_empty() || root.components().any(|c| c == Component::ParentDir) {
            return Err(invalid(
                "Expected a local package directory without parent traversal",
            ));
        }
        let dir = File::from(
            fs::openat2(fs::CWD, root, DIR, Mode::empty(), ResolveFlags::NO_SYMLINKS)
                .map_err(access)?,
        );
        Self::directory(dir)
    }

    fn directory(dir: File) -> Outcome<Self> {
        if !trusted(&dir.metadata().map_err(storage)?) {
            return Err(invalid("Untrusted package directory owner or permissions"));
        }
        Ok(Self(dir))
    }

    pub fn below(root: &File, relative: &str) -> Outcome<Self> {
        let mut parent = root.try_clone().map_err(storage)?;
        for name in relative.split('/') {
            if matches!(name, "" | "." | "..") {
                return Err(invalid("Invalid installed package directory"));
            }
            parent = child(&parent, name, DIR)?;
            if !private(&parent.metadata().map_err(storage)?) {
                return Err(invalid("Expected a private installed package directory"));
            }
        }
        Ok(Self(parent))
    }

    pub fn file(&self, path: &str, maximum: u64) -> Outcome<Vec<u8>> {
        self.read_file(path, maximum, false)
    }

    fn read_file(&self, path: &str, maximum: u64, executable: bool) -> Outcome<Vec<u8>> {
        let probe = child(&self.0, path, OFlags::PATH)?;
        let expected = probe.metadata().map_err(storage)?;
        if !expected.is_file() || expected.nlink() != 1 || !trusted(&expected) {
            return Err(invalid(
                "Expected a regular package file without links or shared write access",
            ));
        }
        if executable && expected.mode() & 0o100 == 0 {
            return Err(invalid("Expected an executable package component"));
        }
        if expected.len() > maximum {
            return Err(limit());
        }
        let file = child(
            &self.0,
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY,
        )?;
        if stamp(&file.metadata().map_err(storage)?) != stamp(&expected) {
            return Err(mismatch());
        }
        let mut bytes = Vec::with_capacity(expected.len() as usize + 1);
        (&file)
            .take(expected.len() + 1)
            .read_to_end(&mut bytes)
            .map_err(storage)?;
        if bytes.len() as u64 != expected.len()
            || stamp(&file.metadata().map_err(storage)?) != stamp(&expected)
        {
            return Err(mismatch());
        }
        Ok(bytes)
    }

    pub fn collect(
        &self,
        raw: Vec<u8>,
        package: &PackageManifest,
        inventory: &Inventory,
        installed: bool,
    ) -> Outcome<BTreeMap<String, Vec<u8>>> {
        // Enumerate only expected directories. Unlisted names are rejected
        // before opening them, and the number of entries examined is bounded.
        for (path, names) in &inventory.dirs {
            let dir = child(&self.0, if path.is_empty() { "." } else { path }, DIR)?;
            if !trusted(&dir.metadata().map_err(storage)?) {
                return Err(invalid("Untrusted package subdirectory"));
            }
            let mut remaining = names.clone();
            for entry in Dir::read_from(&dir).map_err(access)? {
                let entry = entry.map_err(access)?;
                let name = entry.file_name().to_str().map_err(|_| mismatch())?;
                if !matches!(name, "." | "..") && !remaining.remove(name) {
                    return Err(mismatch());
                }
            }
            if !remaining.is_empty() {
                return Err(mismatch());
            }
        }
        let mut remaining = MAX_PACKAGE_BYTES - raw.len() as u64;
        let mut files = BTreeMap::from([(ROOT.to_owned(), raw)]);
        for resource in &package.resources {
            let executable = installed && inventory.executable.contains(&resource.path);
            let bytes = self.read_file(&resource.path, remaining, executable)?;
            remaining -= bytes.len() as u64;
            files.insert(resource.path.clone(), bytes);
        }
        Ok(files)
    }
}

fn create(parent: &File, name: &std::ffi::OsStr) -> Outcome<File> {
    fs::mkdirat(parent, name, Mode::RWXU).map_err(access)?;
    let dir = File::from(fs::openat2(parent, name, DIR, Mode::empty(), LOCAL).map_err(access)?);
    let meta = dir.metadata().map_err(storage)?;
    if meta.uid() != geteuid().as_raw() || meta.mode() & 0o7777 != 0o700 {
        return Err(invalid("Expected a new private package directory"));
    }
    Ok(dir)
}

fn write(root: &File, path: &str, bytes: &[u8], executable: bool) -> Outcome<()> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
    let private = Mode::RUSR | Mode::WUSR;
    let mut file = File::from(fs::openat2(root, path, flags, private, LOCAL).map_err(access)?);
    file.write_all(bytes).map_err(storage)?;
    fs::fchmod(&file, if executable { Mode::RWXU } else { private }).map_err(access)?;
    file.sync_all().map_err(storage)
}

pub(super) fn stage(candidate: &PackageCandidate, dest: &Path) -> Outcome<()> {
    let name = dest
        .file_name()
        .ok_or_else(|| invalid("Expected a fresh package directory"))?;
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let Source(parent) = Source::open(parent)?;
    let root = create(&parent, name)?;
    let dirs = &candidate.inventory.dirs;
    for path in dirs.keys().filter(|s| !s.is_empty()) {
        // mkdirat is given exactly one component below an already pinned fd.
        let (ancestor, name) = path.rsplit_once('/').unwrap_or((".", path));
        create(&child(&root, ancestor, DIR)?, name.as_ref())?;
    }
    for (path, bytes) in &candidate.files {
        if path != ROOT {
            write(
                &root,
                path,
                bytes,
                candidate.inventory.executable.contains(path),
            )?;
        }
    }
    for path in dirs.keys().rev().filter(|s| !s.is_empty()) {
        child(&root, path, DIR)?.sync_all().map_err(storage)?;
    }
    // An interrupted staging operation must not look like a complete package.
    write(&root, ROOT, &candidate.files[ROOT], false)?;
    root.sync_all()
        .and_then(|_| parent.sync_all())
        .map_err(storage)
}
