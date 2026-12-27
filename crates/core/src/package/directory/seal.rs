//! The expensive content check runs on a blocking worker. Reopen the same
//! relative names from the pinned directory before the short commit, checking
//! every directory (including empty roots) as well as every declared file.
use super::*;

#[derive(Eq, PartialEq)]
struct Identity {
    stamp: (u64, u64, u64, i64, i64),
    mode: u32,
    mtime: (i64, i64),
}

fn identity(dir: &File, path: &str) -> Outcome<Identity> {
    let meta = child(dir, path, OFlags::PATH)?
        .metadata()
        .map_err(storage)?;
    if !private(&meta) || !(meta.is_dir() || (meta.is_file() && meta.nlink() == 1)) {
        return Err(mismatch());
    }
    Ok(Identity {
        stamp: stamp(&meta),
        mode: meta.mode(),
        mtime: (meta.mtime(), meta.mtime_nsec()),
    })
}

pub(crate) struct PackageSeal {
    home: (u64, u64),
    relative: String,
    entries: Vec<(String, Identity)>,
}

impl PackageSeal {
    pub(in crate::package) fn capture(
        home: &File,
        relative: &str,
        inventory: &Inventory,
    ) -> Outcome<Self> {
        let Source(dir) = Source::below(home, relative)?;
        let root = home.metadata().map_err(storage)?;
        let mut entries = vec![(".".to_owned(), identity(&dir, ".")?)];
        for (parent, names) in &inventory.dirs {
            for name in names {
                let path = if parent.is_empty() {
                    name.clone()
                } else {
                    format!("{parent}/{name}")
                };
                let expected = identity(&dir, &path)?;
                entries.push((path, expected));
            }
        }
        Ok(Self {
            home: (root.dev(), root.ino()),
            relative: relative.to_owned(),
            entries,
        })
    }

    pub(crate) fn verify(&self, home: &File) -> Outcome<()> {
        let root = home.metadata().map_err(storage)?;
        if self.home != (root.dev(), root.ino()) {
            return Err(mismatch());
        }
        let Source(dir) = Source::below(home, &self.relative)?;
        for (path, expected) in &self.entries {
            if identity(&dir, path)? != *expected {
                return Err(mismatch());
            }
        }
        Ok(())
    }
}
