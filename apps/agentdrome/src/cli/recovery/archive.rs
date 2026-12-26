//! One sorted stream of relative entries. Source, verification and restore
//! use the same canonical content digest. No unencrypted archive is created.
use super::{
    envelope::{CHUNK, INVALID, Reader, Secret, Writer},
    files::{self, Stamp},
};
use anyhow::{Context, Result, ensure};
use rustix::fs::Dir;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{File, Permissions},
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
};
use zeroize::Zeroizing;

pub(super) const RECEIPT: &str = ".recovery-receipt";
const HEADER: u8 = 1;
const DATA: u8 = 2;

fn transient(path: &str) -> bool {
    matches!(
        path,
        "endpoint.json"
            | "host.lock"
            | RECEIPT
            | "data/pricing/rates.lock"
            | "data/litellm/rates.lock"
            | "data/price-rules/rates.lock"
            | "data/price-fallback/rates.lock"
    )
}

// SQLite reconstructs this shared-memory index from the WAL. A similarly
// named plugin file without a corresponding database is ordinary user data.
fn sqlite_index(root: &File, path: &str) -> Result<bool> {
    let Some(base) = path
        .strip_suffix("-shm")
        .filter(|p| !p.ends_with('/') && !p.is_empty())
    else {
        return Ok(false);
    };
    let base = Path::new(base);
    let stamp = match files::inspect(root, base) {
        Ok(v) => v,
        Err(e) if e.downcast_ref::<rustix::io::Errno>() == Some(&rustix::io::Errno::NOENT) => {
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    if stamp.dir || stamp.size < 100 {
        return Ok(false);
    }
    let mut db = files::open(root, base, false)?;
    let mut header = [0; 16];
    db.read_exact(&mut header)?;
    stamp.check(&db)?;
    Ok(&header == b"SQLite format 3\0")
}

#[derive(Default)]
struct Bounds {
    paths: usize,
    entries: usize,
}

impl Bounds {
    fn check(&mut self, path: &str) -> Result<()> {
        self.paths += path.len();
        self.entries += 1;
        ensure!(
            self.paths <= 32 * 1024 * 1024 && self.entries <= 200_000,
            "备份文件过多或路径过长"
        );
        ensure!(
            path.len() < 4096
                && path.split('/').count() <= 64
                && !path.contains('\\')
                && !path.chars().any(char::is_control)
                && path
                    .split('/')
                    .all(|p| !matches!(p, "" | "." | "..") && p.len() <= 255),
            "不支持的备份路径"
        );
        Ok(())
    }
}

#[derive(Eq, PartialEq)]
pub(super) struct Inventory {
    root: Stamp,
    entries: BTreeMap<String, Stamp>,
}

impl Inventory {
    pub fn read(root: &File) -> Result<Self> {
        let mut inventory = Self {
            root: Stamp::read(root)?,
            entries: BTreeMap::new(),
        };
        inventory.walk(root, root, "", &mut Bounds::default())?;
        Ok(inventory)
    }

    pub fn require_external(&self, parent: (u64, u64)) -> Result<()> {
        ensure!(
            self.root.identity != parent && self.entries.values().all(|s| s.identity != parent),
            "密钥和备份必须保存在节点目录之外"
        );
        Ok(())
    }

    // Preparing the host may checkpoint its journal. All other staged data
    // must still match the inventory observed before the first readback.
    pub fn check_prepared(self, root: &File) -> Result<()> {
        let other_data = |mut state: Self| {
            for path in ["host.sqlite3", "host.sqlite3-wal", "host.sqlite3-journal"] {
                state.entries.remove(path);
            }
            state.entries
        };
        ensure!(
            other_data(self) == other_data(Self::read(root)?),
            "恢复期间副本已变化"
        );
        Ok(())
    }

    fn walk(&mut self, root: &File, dir: &File, prefix: &str, bounds: &mut Bounds) -> Result<()> {
        for item in Dir::read_from(dir)? {
            let item = item?;
            let name = item.file_name().to_str().context("文件名必须为 UTF-8")?;
            if matches!(name, "." | "..") {
                continue;
            }
            let path = format!("{prefix}{name}");
            bounds.check(&path)?;
            let relative = Path::new(&path);
            let stamp = files::inspect(root, relative)?;
            if transient(&path) || (!stamp.dir && sqlite_index(root, &path)?) {
                ensure!(!stamp.dir, "运行状态路径类型异常");
                continue;
            }
            if stamp.dir {
                let sub = files::open(root, relative, true)?;
                stamp.check(&sub)?;
                self.walk(root, &sub, &format!("{path}/"), bounds)?;
            }
            ensure!(self.entries.insert(path, stamp).is_none(), "目录内容已变化");
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Summary {
    files: u64,
    directories: u64,
    bytes: u64,
    wal_files: u64,
    installed_files: u64,
    sha256: String,
    pub cold_sha256: String,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    dir: bool,
    mode: u32,
    size: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "record", rename_all = "snake_case", deny_unknown_fields)]
enum Record {
    Entry(Entry),
    End(Summary),
}

#[derive(Default)]
struct Manifest {
    bounds: Bounds,
    dirs: BTreeMap<String, u32>,
    last: String,
    files: u64,
    wal_files: u64,
    installed_files: u64,
    bytes: u64,
    has_db: bool,
    has_tls: bool,
    all: Sha256,
    cold: Sha256,
}

impl Manifest {
    fn check(&mut self, entry: &Entry) -> Result<()> {
        let path = &entry.path;
        self.bounds.check(path)?;
        ensure!(
            *path > self.last
                && !transient(path)
                && entry.mode & !0o700 == 0
                && entry.mode & 0o400 != 0,
            INVALID
        );
        if let Some((parent, _)) = path.rsplit_once('/') {
            ensure!(self.dirs.contains_key(parent), INVALID);
        }
        self.last.clone_from(path);
        if entry.dir {
            ensure!(entry.size == 0 && entry.mode & 0o100 != 0, INVALID);
            self.dirs.insert(path.clone(), entry.mode);
        } else {
            self.files += 1;
            self.bytes = self.bytes.checked_add(entry.size).context(INVALID)?;
            self.wal_files += u64::from(path.ends_with("-wal"));
            self.installed_files += u64::from(path.starts_with("installed/"));
            self.has_db |= path == "host.sqlite3" && entry.size > 0;
            self.has_tls |= path == "tls-identity.json" && (1..65536).contains(&entry.size);
        }
        Ok(())
    }

    fn record(&mut self, entry: &Entry, digest: Sha256) -> Result<()> {
        let content = digest.finalize();
        if let Some(hash) = entry.path.strip_prefix("installed/")
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            ensure!(
                !entry.dir && entry.mode & 0o100 != 0 && format!("{content:x}") == hash,
                "安装插件的文件摘要或执行权限不符"
            );
        }
        let meta = serde_json::to_vec(entry)?;
        let apply = |hash: &mut Sha256| {
            hash.update((meta.len() as u64).to_be_bytes());
            hash.update(&meta);
            hash.update(content);
        };
        apply(&mut self.all);
        if entry.path != "rollouts.json" {
            apply(&mut self.cold);
        }
        Ok(())
    }

    fn finish(self) -> Result<Summary> {
        ensure!(self.has_db && self.has_tls, "备份缺少节点身份或宿主数据库");
        Ok(Summary {
            files: self.files,
            directories: self.dirs.len() as u64,
            bytes: self.bytes,
            wal_files: self.wal_files,
            installed_files: self.installed_files,
            sha256: format!("{:x}", self.all.finalize()),
            cold_sha256: format!("{:x}", self.cold.finalize()),
        })
    }
}

pub(super) fn scan(root: &File, mut writer: Option<Writer<'_>>) -> Result<Summary> {
    let before = Inventory::read(root)?;
    let mut manifest = Manifest::default();
    let mut buf = Zeroizing::new(vec![0u8; CHUNK]);
    for (path, stamp) in &before.entries {
        let entry = Entry {
            path: path.clone(),
            dir: stamp.dir,
            mode: stamp.mode & 0o700,
            size: if stamp.dir { 0 } else { stamp.size },
        };
        manifest.check(&entry)?;
        if let Some(out) = &mut writer {
            out.record(
                HEADER,
                &mut serde_json::to_vec(&Record::Entry(entry.clone()))?,
            )?;
        }
        let mut digest = Sha256::new();
        if !stamp.dir {
            let mut file = files::open(root, Path::new(path), false)?;
            stamp.check(&file)?;
            let mut left = stamp.size;
            while left > 0 {
                let len = left.min(CHUNK as u64) as usize;
                file.read_exact(&mut buf[..len])?;
                digest.update(&buf[..len]);
                if let Some(out) = &mut writer {
                    out.record(DATA, &mut buf[..len])?;
                }
                left -= len as u64;
            }
            stamp.check(&file)?;
        }
        manifest.record(&entry, digest)?;
    }
    ensure!(
        Inventory::read(root)? == before,
        "备份期间节点内容已变化，请停止所有写入后重试"
    );
    let result = manifest.finish()?;
    if let Some(mut out) = writer {
        out.record(
            HEADER,
            &mut serde_json::to_vec(&Record::End(result.clone()))?,
        )?;
    }
    Ok(result)
}

pub(super) fn unpack(
    input: &mut dyn Read,
    secret: &Secret,
    root: Option<&File>,
) -> Result<Summary> {
    let mut reader = Reader::new(input, secret)?;
    let mut manifest = Manifest::default();
    loop {
        let record: Record =
            serde_json::from_slice(reader.record(HEADER)?).map_err(|_| anyhow::anyhow!(INVALID))?;
        let entry = match record {
            Record::Entry(entry) => entry,
            Record::End(end) => {
                reader.finish()?;
                if let Some(root) = root {
                    for (path, mode) in manifest.dirs.iter().rev() {
                        let dir = files::open(root, Path::new(path), true)?;
                        dir.set_permissions(Permissions::from_mode(*mode))?;
                        dir.sync_all()?;
                    }
                    root.sync_all()?;
                }
                ensure!(manifest.finish()? == end, INVALID);
                return Ok(end);
            }
        };
        manifest.check(&entry)?;
        let mut digest = Sha256::new();
        let path = Path::new(&entry.path);
        if entry.dir {
            if let Some(root) = root {
                files::mkdir(root, path)?;
            }
        } else {
            let mut output = root.map(|dir| files::create(dir, path)).transpose()?;
            let mut left = entry.size;
            while left > 0 {
                let data = reader.record(DATA)?;
                ensure!(data.len() as u64 == left.min(CHUNK as u64), INVALID);
                digest.update(data);
                if let Some(file) = &mut output {
                    file.write_all(data)?;
                }
                left -= data.len() as u64;
            }
            if let Some(file) = output {
                file.set_permissions(Permissions::from_mode(entry.mode))?;
                file.sync_all()?;
            }
        }
        manifest.record(&entry, digest)?;
    }
}
