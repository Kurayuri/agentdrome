//! Sources are explicitly staged, offline Markdown files. The caller supplies
//! a digest verified separately for every named (non-local) release.
use super::{
    Catalog, Kind, Record,
    document::{MAX_DOCUMENT, version},
    valid_name,
};
use crate::files::{Dir, digest, fingerprint, sha};
use anyhow::{Context as _, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::cmp::Ordering;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    pub id: String,
    pub kind: Kind,
    pub revision: u64,
    pub version: String,
    pub content: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Import {
    id: String,
    kind: Kind,
    revision: u64,
    version: String,
    source: String,
    sha256: Option<String>,
}

fn staged(
    root: &Dir,
    source: &str,
    id: &str,
    version_name: &str,
    kind: Kind,
) -> Result<Option<(String, String)>> {
    version(version_name)?;
    ensure!(
        valid_name(source) && source != "editor" && valid_name(id),
        "无效来源或资源 ID"
    );
    let mut dir = root.duplicate()?;
    let mut ids = vec![];
    for part in ["inbox", source, id, version_name] {
        let Some(found) = dir.child(part, true)? else {
            return Ok(None);
        };
        ids.push(found.id()?);
        dir = found;
    }
    let name = kind.input_file();
    ensure!(
        dir.contains_only(&[name])?,
        "每个来源版本只允许一个 Markdown 文件"
    );
    let Some(doc) = dir.read(name, MAX_DOCUMENT, true)? else {
        return Ok(None);
    };
    let anchor = fingerprint(&(ids, doc.stamp))?;
    Ok(Some((doc.text, anchor)))
}

impl Import {
    pub fn read(self, dir: &Dir) -> Result<(Save, String, String)> {
        let (content, pin) = staged(dir, &self.source, &self.id, &self.version, self.kind)
            .context("无法安全读取来源。请检查私有导入目录、文件名和权限")?
            .context("没有此暂存版本，请先放入本机私有导入目录")?;
        ensure!(
            self.source == "local" || self.sha256.is_some(),
            "命名来源必须提供独立核实的 SHA-256"
        );
        if let Some(expected) = self.sha256 {
            ensure!(
                digest(&expected) && sha(&content) == expected,
                "暂存文件与确认的摘要不符"
            );
        }
        Ok((
            Save {
                id: self.id,
                kind: self.kind,
                revision: self.revision,
                version: self.version,
                content,
            },
            self.source,
            pin,
        ))
    }
}

impl Save {
    pub fn prepare(self, catalog: &Catalog, source: String) -> Result<(String, Kind, Record)> {
        let item = catalog.state.items.get(&self.id);
        let mut record = Record {
            source,
            version: self.version,
            revision: catalog.state.serial + 1,
            sha256: sha(&self.content),
            content: self.content,
        };
        record.validate(&self.id, self.kind, record.revision)?;
        if let Some(item) = item {
            let old = &item.current;
            ensure!(self.kind == item.kind, "同一资源 ID 不能更换类型");
            ensure!(
                self.revision == old.revision,
                "资源修订号已改变，请刷新目录"
            );
            if record.version == old.version
                && record.source == old.source
                && record.content == old.content
            {
                record.revision = old.revision;
            } else {
                ensure!(
                    version(&record.version)? > version(&old.version)?,
                    "请使用更高版本，禁止同版替换或降级"
                );
            }
        } else {
            ensure!(
                self.revision == 0,
                "资源已删除或尚未创建，首次使用请填修订号 0"
            );
        }
        Ok((self.id, self.kind, record))
    }
}

pub fn check(catalog: &Catalog, id: &str, candidate: Option<&str>) -> Result<Value> {
    let item = catalog.state.item(id)?;
    let current = &item.current;
    let name = candidate.unwrap_or(&current.version);
    let order = version(name)?.cmp(&version(&current.version)?);
    let mut result = json!({"status":"editor","id":id,"kind":item.kind,"installed":current.summary(),
        "version":name,"candidate_sha256":null,"network":false});
    if current.source == "editor" {
        return Ok(result);
    }
    result["status"] = json!(
        match staged(&catalog.dir, &current.source, id, name, item.kind) {
            Ok(None) => "missing",
            Err(_) => "unavailable",
            Ok(Some((text, _))) => {
                let proposed = Record {
                    version: name.to_owned(),
                    sha256: sha(&text),
                    content: text,
                    ..current.clone()
                };
                if proposed.validate(id, item.kind, current.revision).is_err() {
                    "invalid"
                } else {
                    result["candidate_sha256"] = json!(proposed.sha256);
                    match order {
                        Ordering::Greater => "newer",
                        Ordering::Less => "older",
                        Ordering::Equal if proposed.sha256 == current.sha256 => "current",
                        Ordering::Equal => "changed",
                    }
                }
            }
        }
    );
    Ok(result)
}
