//! Local-only, stopped-node recovery. Never connect to an endpoint, open
//! the application store or run an installed executable in these commands.
mod archive;
mod envelope;
mod files;
mod proof;
mod state;
pub(crate) mod supervised;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use archive::{Inventory, Summary};
use clap::{Args, Subcommand};
use envelope::{Secret, Writer};
use files::{Home, Slot, Stamp};
pub(super) use proof::restored_from;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub(super) enum Recovery {
    /// Preview an encrypted backup of this stopped node
    Backup {
        #[command(flatten)]
        files: Inputs,
        /// Generate a new, independent 32-byte key on apply only
        #[arg(long)]
        create_key: bool,
        #[command(flatten)]
        confirm: Confirm,
    },
    /// Authenticate the entire backup without extracting any files
    Verify {
        #[command(flatten)]
        files: Inputs,
    },
    /// Preview restore into an absent directory. --home selects the local lock only
    Restore {
        #[command(flatten)]
        files: Inputs,
        #[arg(long)]
        to: PathBuf,
        #[command(flatten)]
        confirm: Confirm,
    },
}

#[derive(Args)]
pub(super) struct Inputs {
    /// Encrypted archive outside the data directory
    archive: PathBuf,
    /// Private binary backup key file outside the data directory
    #[arg(long)]
    key_file: PathBuf,
}

#[derive(Args)]
pub(super) struct Confirm {
    /// Confirm this exact plan
    #[arg(long, requires = "expect")]
    apply: bool,
    /// result.plan_sha256 returned by the preview
    #[arg(long, requires = "apply")]
    expect: Option<String>,
}

fn validate_paths(home: &Path, slots: &[&Path]) -> Result<bool> {
    let vault = env::var_os("AGENTDROME_VAULT_KEY_FILE").map(PathBuf::from);
    let mut paths = vec![home];
    for &path in slots {
        ensure!(
            paths
                .iter()
                .all(|p| !path.starts_with(p) && !p.starts_with(path)),
            "节点、备份、密钥和恢复目标须相互独立，不能包含彼此"
        );
        paths.push(path);
    }
    ensure!(paths.iter().all(|p| p.to_str().is_some()), "路径须为 UTF-8");
    if let Some(vault) = &vault {
        // Compare names only. Never open or copy the external account key.
        ensure!(vault.is_absolute(), "请为外置账号密钥提供绝对路径");
        let external = files::absolute(vault)?;
        let resolved = match fs::canonicalize(&external) {
            Ok(path) => path,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => external.clone(),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            [external, resolved]
                .iter()
                .all(|p| paths.iter().all(|s| !p.starts_with(s))),
            "外置账号密钥必须独立保存，请勿将其用于节点备份"
        );
    }
    Ok(vault.is_some())
}

fn load_key(slot: &Slot) -> Result<(Secret, Stamp)> {
    let (mut file, stamp) = slot.reader().context("无法读取私有备份密钥文件")?;
    ensure!(stamp.size == 32, "备份密钥须为 32 个随机字节");
    let mut secret = Secret::default();
    file.read_exact(secret.as_mut())?;
    stamp.check(&file)?;
    slot.unchanged(stamp)?;
    Ok((secret, stamp))
}

/// Caller must already own the host lock. Do not open the host or any plugin.
pub(super) fn cold_digest(home: &Path) -> Result<String> {
    let root = files::directory(&files::absolute(home)?)?;
    Ok(archive::scan(&root, None)?.cold_sha256)
}

struct Job {
    source: PathBuf,
    home: Option<Home>,
    archive: Slot,
    key: Slot,
    target: Option<Slot>,
    external_vault: bool,
}

impl Job {
    fn new(home: &Path, files: Inputs, to: Option<PathBuf>) -> Result<Self> {
        let source = files::absolute(home)?;
        let key = Slot::new(&files.key_file)?;
        let archive = Slot::new(&files.archive)?;
        let target = to.as_deref().map(Slot::new).transpose()?;
        let mut slots = vec![archive.path.as_path(), key.path.as_path()];
        if let Some(dest) = &target {
            slots.push(&dest.path);
            dest.vacant()?;
        }
        let external_vault = validate_paths(&source, &slots)?;
        let home = Home::stopped(&source)?;
        Ok(Self {
            source,
            home,
            archive,
            key,
            target,
            external_vault,
        })
    }

    fn check(&self) -> Result<()> {
        if let Some(home) = &self.home {
            home.check()?;
        } else {
            ensure!(
                Home::stopped(&self.source)?.is_none(),
                "原节点目录状态已变化"
            );
        }
        if let Some(dest) = &self.target {
            dest.vacant()?;
        }
        Ok(())
    }

    fn plan(
        &self,
        mode: &str,
        summary: &Summary,
        key: Option<Stamp>,
        archive: Option<Stamp>,
        confirm: Option<&Confirm>,
    ) -> Result<Value> {
        let mut result = json!({
            "mode":mode,
            "lock_home":self.source,
            "lock_home_present":self.home.is_some(),
            "archive":self.archive.path,
            "key_file":self.key.path,
            "create_key":key.is_none(),
            "to":self.target.as_ref().map(|t|&t.path),
            "snapshot":summary,
            "external_vault_key_configured":self.external_vault,
            "started":false,
            "verified":archive.is_some(),
        });
        if mode == "backup" {
            result["source"] = json!(self.source);
        } else {
            result["home_notice"] =
                json!("--home 只指定本机停机锁目录。请核对原备份摘要，恢复成功后再核对节点身份。");
        }
        if let Some(confirm) = confirm {
            // Bind confirmation to actual directories, including an absent
            // output's parent. Replacing a directory invalidates its plan.
            let dirs = (
                self.home
                    .as_ref()
                    .map(|h| Stamp::read(&h.root))
                    .transpose()?
                    .map(|s| s.identity),
                self.key.parent_id()?,
                self.archive.parent_id()?,
                self.target.as_ref().map(Slot::parent_id).transpose()?,
            );
            let digest = Sha256::digest(serde_json::to_vec(&(&result, key, archive, dirs))?);
            let plan = format!("{digest:x}");
            ensure!(
                !confirm.apply || confirm.expect.as_ref() == Some(&plan),
                "预演内容已变化或确认摘要不匹配，请重新预演"
            );
            result["plan_sha256"] = json!(plan);
        }
        let preview = confirm.is_some_and(|c| !c.apply);
        Ok(json!({"status":if preview {"preview"} else {"ok"}, "result":result}))
    }

    fn backup(&self, create_key: bool, confirm: Confirm) -> Result<Value> {
        let home = self.home.as_ref().context("找不到已初始化的节点目录")?;
        self.archive.vacant()?;
        let existing = if create_key {
            self.key.vacant()?;
            None
        } else {
            Some(load_key(&self.key)?)
        };
        let before = Inventory::read(&home.root)?;
        before.require_external(self.key.parent_id()?)?;
        before.require_external(self.archive.parent_id()?)?;
        let snapshot = archive::scan(&home.root, None)?;
        self.check()?;
        let mut output = self.plan(
            "backup",
            &snapshot,
            existing.as_ref().map(|(_, stamp)| *stamp),
            None,
            Some(&confirm),
        )?;
        if !confirm.apply {
            return Ok(output);
        }

        let (secret, key_stamp) = match existing {
            Some((key, stamp)) => (key, Some(stamp)),
            None => (envelope::generate()?, None),
        };
        let mut temp = self.archive.temp()?;
        let writer = Writer::new(temp.as_file_mut(), &secret)?;
        ensure!(
            archive::scan(&home.root, Some(writer))? == snapshot,
            "节点文件已变化"
        );
        let file = temp.as_file_mut();
        file.sync_all()?;
        file.rewind()?;
        ensure!(
            archive::unpack(file, &secret, None)? == snapshot,
            "备份回读校验失败"
        );
        ensure!(
            before == Inventory::read(&home.root)?,
            "备份过程中节点目录已变化"
        );
        self.check()?;
        self.archive.vacant()?;
        if let Some(stamp) = key_stamp {
            self.key.unchanged(stamp)?;
        } else {
            // A publication failure may leave a usable new key, never an
            // archive without its key. Neither output replaces existing data.
            let mut key = self.key.temp()?;
            key.write_all(secret.as_ref())?;
            self.key.publish(key.path(), key.as_file())?;
        }
        self.archive.publish(temp.path(), temp.as_file())?;
        output["result"]["verified"] = json!(true);
        Ok(output)
    }

    fn read(&self, confirm: Option<Confirm>) -> Result<Value> {
        let (secret, key_stamp) = load_key(&self.key)?;
        let (mut file, archive_stamp) = self.archive.reader()?;
        let snapshot = archive::unpack(&mut file, &secret, None)?;
        let check = || -> Result<()> {
            self.key.unchanged(key_stamp)?;
            self.archive.unchanged(archive_stamp)?;
            self.check()
        };
        check()?;
        let mode = if self.target.is_some() {
            "restore"
        } else {
            "verify"
        };
        let mut output = self.plan(
            mode,
            &snapshot,
            Some(key_stamp),
            Some(archive_stamp),
            confirm.as_ref(),
        )?;
        if !confirm.is_some_and(|c| c.apply) {
            return Ok(output);
        }

        let target = self.target.as_ref().context("缺少恢复目标")?;
        let (restored, report) = target.with_stage(|staged, stage| {
            file.rewind()?;
            ensure!(
                archive::unpack(&mut file, &secret, Some(stage))? == snapshot,
                "归档内容已变化"
            );
            let root = &stage.root;
            let extracted = Inventory::read(root)?;
            ensure!(archive::scan(root, None)? == snapshot, "恢复内容回读不一致");
            let report = state::prepare(root)?;
            let restored = proof::write(root, &snapshot.cold_sha256, &secret)?;
            extracted.check_prepared(root)?;
            ensure!(
                restored_from(staged, &snapshot.cold_sha256, &self.key.path)?,
                "恢复凭据校验失败"
            );
            check()?;
            Ok((restored, report))
        })?;
        output["result"]["restored_sha256"] = json!(restored);
        output["result"]["restored_node"] = report.node;
        output["result"]["disabled_probe_plans"] = json!(report.disabled_probe_plans);
        Ok(output)
    }
}

impl Recovery {
    pub(super) fn run(self, home: &Path) -> Result<Value> {
        match self {
            Self::Backup {
                files,
                create_key,
                confirm,
            } => Job::new(home, files, None)?.backup(create_key, confirm),
            Self::Verify { files } => Job::new(home, files, None)?.read(None),
            Self::Restore { files, to, confirm } => {
                Job::new(home, files, Some(to))?.read(Some(confirm))
            }
        }
    }
}
