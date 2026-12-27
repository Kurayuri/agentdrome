//! Only a single child name crosses the wire. A private workspace can be
//! created at confirmation. A deployment-provided workspace must exist.
use super::{Outcome, Owner, changed, invalid, storage};
use agentdrome_platform::{files::ensure_private_dir, launch::Project};
use rustix::{fs::OFlags, process::geteuid};
use serde::Serialize;
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_CHOICES: usize = 128;

pub(super) struct Workspaces {
    root: PathBuf,
    private: bool,
}

#[derive(Serialize)]
pub(super) struct Choice {
    path: PathBuf,
    project: Option<Project>,
}

fn label(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && name.trim() == name
        && !name.starts_with('.')
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

fn safe(dir: &Path) -> Outcome<()> {
    let meta = dir.symlink_metadata().map_err(|_| changed())?;
    if !meta.is_dir()
        || meta.uid() != geteuid().as_raw()
        || meta.mode() & 0o022 != 0
        || dir.canonicalize().as_deref().ok() != Some(dir)
    {
        return Err(changed());
    }
    Ok(())
}

impl Workspaces {
    pub fn for_owner(home: &Path, owner: &Owner) -> Outcome<Self> {
        Self::new(
            home,
            owner,
            env::var_os("AGENTDROME_WORKSPACE_ROOT").map(PathBuf::from),
        )
    }

    pub fn new(home: &Path, owner: &Owner, configured: Option<PathBuf>) -> Outcome<Self> {
        if let Some(root) = configured {
            if !root.is_absolute() || home.starts_with(&root) || root.starts_with(home) {
                return Err(invalid());
            }
            safe(&root)?;
            return Ok(Self {
                root,
                private: false,
            });
        }
        // A delegated administrator never inherits the node operator's default
        // workspace, even if both selected the same native account.
        let issuer = Uuid::parse_str(&owner.issuer).map_err(|_| invalid())?;
        let operator = Uuid::parse_str(&owner.operator).map_err(|_| invalid())?;
        let root = home.join("workspaces").join(format!("{issuer}-{operator}"));
        for dir in [root.parent().ok_or_else(changed)?, &root] {
            match dir.symlink_metadata() {
                Err(e) if e.kind() == ErrorKind::NotFound => break,
                _ => safe(dir)?,
            }
        }
        Ok(Self {
            root,
            private: true,
        })
    }

    pub fn list(&self) -> Vec<String> {
        let mut names = Vec::new();
        if self.private && self.choose("default").is_ok() {
            names.push("default".to_owned());
        }
        if let Ok(items) = self.root.read_dir() {
            for entry in items.take(1024).flatten() {
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if !(self.private && name == "default") && self.choose(&name).is_ok() {
                    names.push(name);
                    if names.len() == MAX_CHOICES {
                        break;
                    }
                }
            }
        }
        names.sort();
        names
    }

    pub fn choose(&self, name: &str) -> Outcome<Choice> {
        if !label(name) {
            return Err(invalid());
        }
        let path = self.root.join(name);
        let absent = path
            .symlink_metadata()
            .is_err_and(|e| e.kind() == ErrorKind::NotFound);
        let project = if self.private && name == "default" && absent {
            None
        } else {
            safe(&self.root)?;
            safe(&path)?;
            Some(Project::inspect(path.clone()).map_err(|_| changed())?)
        };
        Ok(Choice { path, project })
    }

    pub fn existing(&self, name: &str) -> Outcome<PathBuf> {
        Ok(self.choose(name)?.project.ok_or_else(changed)?.path)
    }

    pub fn materialize(&self, name: &str) -> Outcome<Project> {
        let choice = self.choose(name)?;
        if let Some(project) = choice.project {
            return Ok(project);
        }
        ensure_private_dir(self.root.parent().ok_or_else(changed)?).map_err(storage)?;
        ensure_private_dir(&self.root).map_err(storage)?;
        ensure_private_dir(&choice.path).map_err(storage)?;
        self.choose(name)?.project.ok_or_else(changed)
    }

    pub fn open(&self, name: &str, project: &Project) -> Outcome<File> {
        let current = self.choose(name)?;
        if current.project.as_ref() != Some(project) {
            return Err(changed());
        }
        // Pin the directory for chdir, including the interval before exec.
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags((OFlags::DIRECTORY | OFlags::NOFOLLOW).bits() as i32)
            .open(&project.path)
            .map_err(|_| changed())?;
        let held = dir.metadata().map_err(|_| changed())?;
        let live = fs::metadata(&project.path).map_err(|_| changed())?;
        if (held.dev(), held.ino()) != (live.dev(), live.ino())
            || self.choose(name)?.project.as_ref() != Some(project)
        {
            return Err(changed());
        }
        Ok(dir)
    }
}
