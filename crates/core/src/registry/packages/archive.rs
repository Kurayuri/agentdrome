//! Private, immutable, content-addressed directories. A complete directory is
//! not active until the registry points at it. Never overwrite an old version.
use super::*;
use crate::{backend::Backend, storage::private_dir};
use rusqlite::{Connection, OptionalExtension};
use rustix::fs::{self, Mode, OFlags, RenameFlags, ResolveFlags};
use std::{
    fs::{File, Permissions},
    os::unix::fs::PermissionsExt,
};
use tempfile::{Builder, TempDir};

impl Release {
    pub(super) fn read(&self, home: &Path) -> Outcome<PackageCandidate> {
        self.read_at(&open_dir(home)?)
            .map(|(candidate, _)| candidate)
    }

    pub(super) fn read_at(&self, home: &File) -> Outcome<(PackageCandidate, PackageSeal)> {
        if !hash(&self.sha256) {
            return Err(changed());
        }
        self.check(home, &format!("packages/{}", self.sha256))
    }

    fn check(&self, root: &File, relative: &str) -> Outcome<(PackageCandidate, PackageSeal)> {
        let seal = self.manifest.capture(root, relative)?;
        let candidate = PackageCandidate::read_installed_at(root, relative)?;
        if candidate.sha256() != self.sha256 || candidate.manifest() != &self.manifest {
            return Err(changed());
        }
        seal.verify(root)?;
        Ok((candidate, seal))
    }
}

pub(super) fn open_dir(path: &Path) -> Outcome<File> {
    fs::openat2(
        fs::CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .map(File::from)
    .map_err(internal_error)
}

struct Trial {
    temp: TempDir,
    root: PathBuf,
    payload: PathBuf,
    release: Release,
    seal: PackageSeal,
}

impl Trial {
    fn stage(home: &Path, candidate: &PackageCandidate) -> Outcome<Self> {
        let root = home.join("packages");
        private_dir(&root).map_err(internal_error)?;
        let temp = Builder::new()
            .prefix(".trial-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(&root)
            .map_err(internal_error)?;
        let payload = temp.path().join("payload");
        candidate.write_to(&payload)?;
        let release = Release::from(candidate);
        let (_, seal) = release.check(&open_dir(temp.path())?, "payload")?;
        Ok(Self {
            temp,
            root,
            payload,
            release,
            seal,
        })
    }

    fn archive(&self, home: &Path) -> Outcome<PackageSeal> {
        let dir = open_dir(&self.root)?;
        let stage = open_dir(self.temp.path())?;
        self.seal.verify(&stage)?;
        let result = fs::renameat_with(
            &stage,
            "payload",
            &dir,
            self.release.sha256.as_str(),
            RenameFlags::NOREPLACE,
        );
        match result {
            Ok(()) => dir.sync_all().map_err(internal_error)?,
            // A prior interruption can leave the exact same complete archive.
            // Reuse it only after rechecking its bytes and declaration.
            Err(rustix::io::Errno::EXIST) => (),
            Err(e) => return Err(internal_error(e)),
        }
        self.release.read_at(&open_dir(home)?).map(|(_, seal)| seal)
    }
}

pub(super) async fn archive(
    home: &Path,
    candidate: Arc<PackageCandidate>,
    rollback: bool,
    admit: impl Fn() -> Outcome<()> + Send,
) -> Outcome<PackageSeal> {
    let root = home.to_owned();
    let trial = tokio::task::spawn_blocking(move || Trial::stage(&root, &candidate))
        .await
        .map_err(internal_error)??;
    let trial = Arc::new(trial);
    for component in &trial.release.manifest.components {
        if component.runtime != PackageRuntime::ProcessV1 {
            continue;
        }
        admit()?;
        let path = trial.payload.join(&component.entry);
        // Use a throwaway home for discovery. In particular, do not run an
        // installation hook or hand out access to any sibling's grants.
        let actual = Backend::ProcessV1(&path)
            .discover(trial.temp.path())
            .await?;
        if actual != component.manifest {
            return Err(bad("Process declaration differs from the reviewed package"));
        }
        // Each executable can affect the next one. Revalidate the whole tree
        // before another entry is admitted, not just before the final rename.
        let checked = trial.clone();
        tokio::task::spawn_blocking(move || {
            let root = open_dir(checked.temp.path())?;
            checked.release.check(&root, "payload")?;
            checked.seal.verify(&root)
        })
        .await
        .map_err(internal_error)??;
    }
    admit()?;
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || {
        if rollback {
            trial
                .release
                .read_at(&open_dir(&home)?)
                .map(|(_, seal)| seal)
        } else {
            trial.archive(&home)
        }
    })
    .await
    .map_err(internal_error)?
}

impl Store {
    /// Verify a stopped copy beside the ordinary single-file inventory. No
    /// discovery or repair of the restored registration is permitted here.
    pub fn validate_recovery_packages(db: &Connection, root: &File) -> anyhow::Result<()> {
        let raw: Option<String> = db
            .query_row("SELECT v FROM kv WHERE k='registry'", [], |row| row.get(0))
            .optional()?;
        if let Some(raw) = raw {
            let settings: Settings = serde_json::from_str(&raw)?;
            settings.package_members()?;
            for record in settings.packages.values() {
                record.active.read_at(root)?;
                if let Some(previous) = &record.previous {
                    previous.read_at(root)?;
                }
            }
        }
        Ok(())
    }
}
