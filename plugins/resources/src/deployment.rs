//! Each operation affects exactly one native file in one default CLI home.
//! No other application's live copy is rewritten when a template changes.
mod layout;
mod publish;
use crate::{
    catalog::{Catalog, Copy, Item, Kind, PromptPosition, Slot, Undo, diff},
    files::{digest, fingerprint, sha},
};
use anyhow::{Context as _, Result, bail, ensure};
pub(crate) use layout::Root;
use layout::{LIMIT, View};
pub use publish::{Pending, recover};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Set {
    pub id: String,
    pub revision: u64,
    pub enabled: bool,
    pub expect: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rollback {
    pub id: String,
    pub receipt: String,
}

pub struct Plan {
    pub report: Value,
    id: String,
    before: View,
    output: Option<String>,
    next: Option<Slot>,
}

fn render(kind: Kind, id: &str, active: &Copy) -> String {
    match kind {
        Kind::Skill => active.record.content.clone(),
        Kind::Prompt => active.record.block(id),
    }
}

fn available(root: &Root, id: &str, item: &Item, view: &View) -> Result<()> {
    match root.status(id, item, view)? {
        "disabled" | "enabled" | "outdated" => Ok(()),
        "missing" | "modified" => bail!(
            "受管内容已被移动、手改或替换，已保留文件。请核对后恢复原文或使用 resources.detach"
        ),
        "conflict" => bail!("目标已存在未受管内容或重复标记，无法接管"),
        _ => bail!("应用根目录已变更，请恢复原目录或在核对后解除托管"),
    }
}

impl Plan {
    pub fn set(catalog: &Catalog, root: &Root, request: Set) -> Result<Self> {
        let item = catalog.state.selected(&request.id, request.revision)?;
        let active = request.enabled.then(|| item.current.clone());
        let plan = Self::build(catalog, root, request.id, item, active, None)?;
        if let Some(expected) = request.expect {
            ensure!(
                plan.report["expect"] == expected,
                "目标计划已过期，请重新核对文件和版本"
            );
        }
        Ok(plan)
    }

    pub fn rollback(catalog: &Catalog, root: &Root, request: Rollback) -> Result<Self> {
        let item = catalog.state.item(&request.id)?;
        let undo = item
            .apps
            .get(&root.app)
            .and_then(|s| s.undo.as_ref())
            .filter(|u| digest(&request.receipt) && u.receipt == request.receipt)
            .context("回退凭据不存在、已过期或不适用于此应用")?;
        let previous = undo.previous.as_ref().map(|p| p.record.clone());
        Self::build(
            catalog,
            root,
            request.id,
            item,
            previous,
            Some(&undo.receipt),
        )
    }

    fn build(
        catalog: &Catalog,
        root: &Root,
        id: String,
        item: &Item,
        desired: Option<crate::catalog::Record>,
        rollback: Option<&str>,
    ) -> Result<Self> {
        let before = root
            .read(item.kind, &id)
            .context("请核对原生文件的大小、格式、所有权、权限和链接")?;
        available(root, &id, item, &before)?;
        let original = item.active(root.app);
        let changed = original.map(|copy| &copy.record) != desired.as_ref();
        let restore = rollback
            .and_then(|_| item.apps.get(&root.app)?.undo.as_ref())
            .and_then(|undo| undo.position.as_ref().zip(undo.previous.as_ref()));
        let created = original
            .or_else(|| restore.map(|(_, p)| p))
            .map(|copy| copy.created)
            .unwrap_or_else(|| root.created(&catalog.state, &before, item.kind));
        let active = desired.map(|record| Copy {
            record,
            created,
            owner: root.key.clone(),
        });
        let old = original
            .map(|copy| render(item.kind, &id, copy))
            .unwrap_or_default();
        let new = active
            .as_ref()
            .map(|copy| render(item.kind, &id, copy))
            .unwrap_or_default();
        let output = if !changed {
            before.file.as_ref().map(|f| f.text.clone())
        } else if item.kind == Kind::Skill {
            active.as_ref().map(|_| new.clone())
        } else {
            let text = if original.is_some() {
                before.text().replacen(&old, &new, 1)
            } else if let Some((position, previous)) = restore {
                ensure!(
                    before.owner(item.kind)? == previous.owner
                        && before.stamp().map(|s| &s.sha256) == position.after.as_ref()
                        && before.text().is_char_boundary(position.offset),
                    "提示词停用后目标已变化，无法确认原位置，已保留文件"
                );
                let mut restored = before.text().to_owned();
                restored.insert_str(position.offset, &new);
                ensure!(sha(&restored) == position.before, "提示词原位置校验失败");
                restored
            } else {
                format!("{}{new}", before.text())
            };
            (!(text.is_empty() && created)).then_some(text)
        };
        ensure!(
            output.as_ref().is_none_or(|s| s.len() <= LIMIT),
            "应用文件将超过 512 KiB，已停止写入"
        );
        let mode = before.stamp().map_or(0o600, |s| s.mode);
        ensure!(
            !changed || mode & 0o200 != 0,
            "保留只读文件，请先在本机核对权限"
        );
        let after = output.as_ref().map(sha);
        let state = &catalog.state;
        let expect = fingerprint(&(
            "resources-v1",
            &state.node,
            state.serial,
            root.app,
            &root.key,
            &id,
            item.kind,
            &item.current,
            item.apps.get(&root.app),
            &before.chain,
            before.stamp(),
            &after,
            rollback,
            &active,
        ))?;
        let undo = if changed && rollback.is_none() {
            let position = if item.kind == Kind::Prompt && active.is_none() {
                Some(PromptPosition {
                    offset: before
                        .text()
                        .find(&old)
                        .context("未找到已投放的提示词段落")?,
                    before: before.stamp().context("受管文件缺失")?.sha256.clone(),
                    after: after.clone(),
                })
            } else {
                None
            };
            Some(Undo {
                receipt: sha(format!("resources-undo-v1:{expect}")),
                previous: original.cloned(),
                position,
            })
        } else {
            None
        };
        let report = json!({"status":"preview","scope":"user","app":root.app,"id":id,"kind":item.kind,
            "version":item.current.version,"revision":item.current.revision,"enabled":active.is_some(),
            "deployed":active.as_ref().map(|p|p.record.summary()),"changed":changed,"expect":expect,
            "rollback":undo.as_ref().map(Undo::summary),"operation":if rollback.is_some() {"rollback"} else {"set"},
            "file":root.relative(item.kind,&id),"previous":original.map(|p|p.record.summary()),
            "before_sha256":before.stamp().map(|s|&s.sha256),"after_sha256":after,
            "diff":diff(&old,&new),"preserved_bytes":before.text().len()-old.len(),
            "file_mode":format!("{mode:04o}")});
        let next = (active.is_some() || undo.is_some()).then(|| Slot {
            root: root.key.clone(),
            active,
            undo,
        });
        Ok(Self {
            report,
            id,
            before,
            output,
            next,
        })
    }

    pub fn commit(mut self, catalog: &mut Catalog, root: &Root) -> Result<Value> {
        if self.report["changed"] == true {
            if self.report["before_sha256"] == self.report["after_sha256"] {
                // A metadata-only release still needs an exact read-back.
                let kind = catalog.state.item(&self.id)?.kind;
                let view = root.read(kind, &self.id)?;
                ensure!(
                    self.before.chain == view.chain
                        && self.before.stamp() == view.stamp()
                        && !view.extra,
                    "目标已变化，请重新预览"
                );
                if let Some(active) = self.next.as_mut().and_then(|slot| slot.active.as_mut()) {
                    active.owner = view.owner(kind)?;
                }
                let mut state = catalog.state.clone();
                state.change_slot(&self.id, root.app, self.next)?;
                catalog.persist(state)?;
            } else {
                publish::apply(catalog, root, &self.id, self.before, self.output, self.next)?;
            }
        }
        self.report["status"] = json!("applied");
        Ok(self.report)
    }
}
