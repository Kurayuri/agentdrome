//! Read the destination through its public capabilities. A provider write may
//! follow a committed placeholder account after an interruption. Only that
//! exact inactive local account is eligible for reuse.
use crate::{
    batch::digest,
    mapping::{Fields, Item, Record},
};
use agentdrome_plugin_sdk::Context;
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(serde::Serialize)]
struct Catalog {
    active: BTreeMap<String, Value>,
    retired: BTreeSet<String>,
}

impl Catalog {
    fn read(ctx: &mut Context, cap: &str, field: &str) -> Result<Self> {
        let reply = ctx.call(cap, json!({}))?;
        let mut active = BTreeMap::new();
        for row in reply[field].as_array().context("目标目录无效")? {
            let id = row["id"].as_str().context("目录标识无效")?.to_owned();
            let mut public = json!({});
            for key in [
                "id",
                "app",
                "name",
                "kind",
                "custody",
                "revision",
                "status",
                "account_id",
                "model",
                "protocol",
                "base_url",
                "assigned",
            ] {
                if let Some(value) = row.get(key) {
                    public[key] = value.clone();
                }
            }
            ensure!(active.insert(id, public).is_none(), "目标目录存在重复 ID");
        }
        let retired: BTreeSet<String> = reply
            .get("retired")
            .map(|ids| serde_json::from_value(ids.clone()))
            .transpose()
            .context("已删除条目列表无效")?
            .unwrap_or_default();
        ensure!(
            retired.iter().all(|id| !active.contains_key(id)),
            "已删除条目仍在目录中"
        );
        Ok(Self { active, retired })
    }
}

#[derive(serde::Serialize)]
pub struct Target {
    accounts: Catalog,
    providers: Option<Catalog>,
}

fn matches_record(record: &Value, current: &Value) -> bool {
    record.as_object().is_some_and(|values| {
        values
            .iter()
            .all(|(key, value)| current.get(key) == Some(value))
    })
}

fn placeholder(record: &Record, account: &Value) -> bool {
    let native = matches!(
        record.fields,
        Fields::Account { .. }
            | Fields::Provider {
                protocol: "native",
                ..
            }
    );
    let (kind, status) = if native {
        ("native", "login_required")
    } else {
        ("api_key", "unavailable")
    };
    account["id"] == record.id
        && account["name"] == record.name
        && account["app"] == record.app
        && account["kind"] == kind
        && account["custody"] == "local"
        && account["revision"] == 1
        && account["status"] == status
}

impl Target {
    pub fn read(ctx: &mut Context, accounts: bool) -> Result<Self> {
        let accounts_catalog = Catalog::read(ctx, "account.list", "accounts")?;
        let providers = if accounts {
            None
        } else {
            Some(Catalog::read(ctx, "provider.list", "providers")?)
        };
        Ok(Self {
            accounts: accounts_catalog,
            providers,
        })
    }

    pub fn counts(&self) -> Value {
        let mut counts = json!({"accounts":self.accounts.active.len(),"retired_accounts":self.accounts.retired.len()});
        if let Some(providers) = &self.providers {
            counts["providers"] = json!(providers.active.len());
            counts["retired_providers"] = json!(providers.retired.len());
        }
        counts
    }

    pub fn expected(&self, items: &[Item]) -> Value {
        let mut counts = self.counts();
        let candidates = items.iter().filter(|item| item.status == "matched");
        let new_accounts = candidates
            .clone()
            .filter(|item| item.decision != "resume_placeholder")
            .count();
        counts["accounts"] = json!(self.accounts.active.len() + new_accounts);
        if let Some(providers) = &self.providers {
            counts["providers"] = json!(providers.active.len() + candidates.count());
        }
        counts
    }

    pub fn revision(&self) -> Result<String> {
        digest(self)
    }

    pub fn plan(&self, items: &mut [Item]) -> Result<()> {
        let catalog = self.providers.as_ref().unwrap_or(&self.accounts);
        let mut seen = HashMap::new();
        for item in items.iter_mut().filter(|item| item.status == "matched") {
            let record = &item.record;
            let id = &record.id;
            let incoming = serde_json::to_value(record)?;
            let (status, decision, reason) = if catalog.retired.contains(id) {
                (
                    "duplicate",
                    "retired",
                    "此来源的条目已删除，不自动恢复。若需使用，请手动新建并授权",
                )
            } else if let Some(current) = catalog.active.get(id) {
                if matches_record(&incoming, current) {
                    ("duplicate", "existing", "同一来源标识已存在，保留现有绑定")
                } else {
                    (
                        "duplicate",
                        "existing_changed",
                        "同一标识的公开字段有变化，保留现有条目与绑定",
                    )
                }
            } else if let Some(first) = seen.get(id) {
                if *first == incoming {
                    (
                        "duplicate",
                        "batch_duplicate",
                        "本批已包含同一来源标识和公开字段",
                    )
                } else {
                    (
                        "duplicate",
                        "batch_conflict",
                        "本批同一标识的公开字段不一致，采用首先匹配的条目",
                    )
                }
            } else if self.providers.is_some() && self.accounts.retired.contains(id) {
                (
                    "skipped",
                    "account_retired",
                    "配套账号已删除，请手动新建账号与供应商",
                )
            } else if let Some(account) = self.accounts.active.get(id) {
                if placeholder(record, account) {
                    seen.insert(id, incoming);
                    (
                        "matched",
                        "resume_placeholder",
                        "复用上次中断时已写入的本机待授权账号，完成供应商导入后需重新授权",
                    )
                } else {
                    (
                        "skipped",
                        "account_conflict",
                        "同一 ID 的账号状态或公开字段有变化，请手动核对账号与供应商",
                    )
                }
            } else {
                seen.insert(id, incoming);
                continue;
            };
            item.status = status;
            item.decision = decision;
            item.reason = reason;
        }
        Ok(())
    }

    pub fn verify(&self, items: &[Item]) -> Result<usize> {
        let mut verified = 0;
        for item in items.iter().filter(|item| item.status == "inserted") {
            let record = &item.record;
            ensure!(
                self.accounts
                    .active
                    .get(&record.id)
                    .is_some_and(|row| placeholder(record, row)),
                "导入后账号核对失败，请检查目录并重新预览"
            );
            if let Some(providers) = &self.providers {
                let incoming = serde_json::to_value(record)?;
                ensure!(
                    providers
                        .active
                        .get(&record.id)
                        .is_some_and(|row| matches_record(&incoming, row)
                            && row["account_id"] == record.id
                            && row["custody"] == "local"
                            && row["assigned"] == false
                            && row["revision"] == 1),
                    "导入后供应商或账号关联核对失败，请检查目录并重新预览"
                );
            }
            verified += 1;
        }
        Ok(verified)
    }
}
