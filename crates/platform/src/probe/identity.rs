//! Resolve only the two locally configured names. A plan binds their canonical
//! paths, file identities and SHA-256 values, plus the actual default homes.
use super::{CHANGED, Native, SEARCH};
use crate::{command, files};
use anyhow::{Context, Result, ensure};
use rustix::{
    fs::{self, Mode, OFlags, ResolveFlags},
    process::geteuid,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{File, Metadata},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const LIMIT: u64 = 1024 * 1024 * 1024;

fn valid_path(path: &Path) -> bool {
    path.is_absolute()
        && path
            .to_str()
            .is_some_and(|text| text.len() <= 4096 && !text.chars().any(char::is_control))
        && path.canonicalize().is_ok_and(|p| p == path)
}

#[derive(Serialize, PartialEq, Eq)]
struct Revision {
    device: u64,
    inode: u64,
    size: u64,
    changed: (i64, i64),
    modified: (i64, i64),
}

impl Revision {
    fn of(md: &Metadata) -> Self {
        Self {
            device: md.dev(),
            inode: md.ino(),
            size: md.len(),
            changed: (md.ctime(), md.ctime_nsec()),
            modified: (md.mtime(), md.mtime_nsec()),
        }
    }
}

#[derive(Serialize)]
pub(super) struct Image {
    pub path: PathBuf,
    revision: Revision,
    digest: String,
}

impl Image {
    fn read(name: &str, key: &str) -> Result<Self> {
        let path = command::configured(name, key)
            .with_context(|| format!("找不到本机 {name}，请检查 {key} 和 PATH"))?;
        ensure!(
            valid_path(&path)
                && !matches!(
                    path.file_name().and_then(|s| s.to_str()),
                    Some("npx" | "npx-cli.js" | "npm" | "npm-cli.js")
                ),
            "请指定已安装的本机程序"
        );
        let file = File::from(fs::openat2(
            fs::CWD,
            &path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?);
        let md = file.metadata()?;
        ensure!(
            md.is_file()
                && (md.uid() == geteuid().as_raw() || md.uid() == 0)
                && md.mode() & 0o111 != 0
                && md.mode() & 0o6022 == 0
                && (1..=LIMIT).contains(&md.len()),
            "本机程序权限、类型或大小不符合要求"
        );
        let mut hash = Sha256::new();
        let revision = Revision::of(&md);
        ensure!(
            io::copy(&mut (&file).take(md.len() + 1), &mut hash)? == md.len()
                && revision == Revision::of(&file.metadata()?),
            CHANGED
        );
        Ok(Self {
            path,
            revision,
            digest: format!("{:x}", hash.finalize()),
        })
    }

    fn check(&self) -> Result<()> {
        ensure!(
            valid_path(&self.path) && self.revision == Revision::of(&self.path.symlink_metadata()?),
            CHANGED
        );
        Ok(())
    }
}

fn directory(path: &Path) -> Result<(u64, u64)> {
    ensure!(valid_path(path), "默认目录必须是现有、无链接的绝对路径");
    let md = path.symlink_metadata()?;
    ensure!(
        md.is_dir() && md.uid() == geteuid().as_raw() && md.mode() & 0o002 == 0,
        "默认目录须归当前用户所有且不可供所有人写入"
    );
    Ok((md.dev(), md.ino()))
}

pub(super) struct Resolved {
    pub native: Native,
    pub codex: Image,
    pub lmfpd: Option<Image>,
    pub home: PathBuf,
    pub profile: PathBuf,
}

impl Resolved {
    pub fn load(fingerprint: bool) -> Result<Self> {
        let home = files::home()?;
        let profile = env::var_os("AGENTDROME_CODEX_HOME")
            .or_else(|| env::var_os("CODEX_HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex"));
        let codex = Image::read("codex", "AGENTDROME_CODEX_BIN")?;
        let lmfpd = fingerprint
            .then(|| Image::read("lmfpd", "AGENTDROME_LMFPD_BIN"))
            .transpose()?;
        let environment_sha256 = environment(fingerprint, &home, &profile, &codex, &lmfpd)?;
        let native = Native {
            fingerprint,
            codex_sha256: codex.digest.clone(),
            lmfpd_sha256: lmfpd.as_ref().map(|p| p.digest.clone()),
            environment_sha256,
        };
        let result = Self {
            native,
            codex,
            lmfpd,
            home,
            profile,
        };
        result.check_paths()?;
        Ok(result)
    }

    pub fn check_paths(&self) -> Result<()> {
        self.codex.check()?;
        if let Some(program) = &self.lmfpd {
            program.check()?;
        }
        ensure!(
            environment(
                self.native.fingerprint,
                &self.home,
                &self.profile,
                &self.codex,
                &self.lmfpd
            )? == self.native.environment_sha256,
            CHANGED
        );
        Ok(())
    }
}

fn environment(
    fingerprint: bool,
    home: &Path,
    profile: &Path,
    codex: &Image,
    lmfpd: &Option<Image>,
) -> Result<String> {
    let binding = serde_json::to_vec(&(
        "native-probe-v1",
        fingerprint,
        SEARCH,
        home,
        directory(home)?,
        profile,
        directory(profile)?,
        codex,
        lmfpd,
    ))?;
    Ok(format!("{:x}", Sha256::digest(binding)))
}
