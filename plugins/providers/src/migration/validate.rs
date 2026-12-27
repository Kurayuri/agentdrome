use super::Row;
use crate::{Provider, assigned_revision, assigned_url, lifecycle};
use agentdrome_native_spec::{Route, lookup};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use url::Url;
use uuid::Uuid;

fn identifier(value: &str) -> Result<()> {
    ensure!(Uuid::parse_str(value).is_ok(), "供应商目录标识无效");
    Ok(())
}

fn provider(p: &Provider) -> Result<()> {
    // Reuse the public portable-field validation, including credential-like
    // markers and URL restrictions. Account material has no field in Provider.
    lifecycle::validate_transfer(p)?;
    identifier(&p.id)?;
    identifier(&p.account_id)?;
    ensure!(
        matches!(p.custody.as_str(), "local" | "hub"),
        "托管位置无效"
    );
    let route = lookup(&p.app)
        .and_then(|app| app.route(&p.protocol))
        .context("应用与协议不匹配")?;
    if route == Route::ProxyOnly {
        ensure!(
            !p.assigned && p.custody == "local",
            "代理协议仅允许本机账号"
        );
    }
    if !p.assigned {
        ensure!(
            p.revision > 0
                && p.assigned_by.is_none()
                && p.upstream_revision.is_none()
                && route.accepts(&p.custody)
                && (route != Route::Native || p.balance_method.disabled()),
            "本机供应商授权不一致"
        );
        return Ok(());
    }
    ensure!(
        p.custody == "hub" && route.accepts(&p.custody) && p.balance_method.disabled(),
        "节点分配不允许持有密钥或查询余额"
    );
    let port = Url::parse(&p.base_url)?
        .port()
        .context("缺少本地中继端口")?;
    ensure!(
        p.base_url == assigned_url(&p.id, &p.protocol, port.into()),
        "节点中继地址不一致"
    );
    match (&p.assigned_by, p.upstream_revision) {
        (Some(hub), Some(version)) => {
            identifier(hub)?;
            let mut offer = p.clone();
            offer.revision = version;
            ensure!(
                p.revision == assigned_revision(&offer)?,
                "节点分配修订不一致"
            );
        }
        // A legacy item without issuer proof stays inaccessible. Never infer
        // or replace the issuing hub from the node's current pairing.
        (None, None) => {}
        _ => anyhow::bail!("节点授权来源不完整"),
    }
    Ok(())
}

pub(super) fn records(rows: &[Row]) -> Result<Value> {
    let mut active = BTreeMap::new();
    let mut retired = BTreeSet::new();
    let mut history = BTreeMap::new();
    let mut assigned = 0;
    let mut accounts = BTreeSet::new();
    for row in rows {
        match row {
            Row::Current { provider: p } => {
                provider(p)?;
                ensure!(active.insert(&p.id, p).is_none(), "供应商重复");
                if p.assigned {
                    assigned += 1;
                } else {
                    accounts.insert(&p.account_id);
                }
            }
            Row::Retired { id } => {
                identifier(id)?;
                ensure!(retired.insert(id), "删除标记重复");
            }
            Row::History {
                provider: p,
                saved_at,
                reason,
            } => {
                provider(p)?;
                ensure!(
                    !p.assigned
                        && *saved_at >= 0
                        && matches!(reason.as_str(), "save" | "remove" | "revert"),
                    "历史版本来源不明"
                );
                if let Some(prior) = history.insert(&p.id, p) {
                    ensure!(
                        prior.revision < p.revision
                            && prior.app == p.app
                            && prior.custody == p.custody,
                        "历史版本次序或所属范围不一致"
                    );
                }
            }
        }
    }
    ensure!(
        active.keys().all(|id| !retired.contains(id)),
        "生效目录中出现已删除的供应商"
    );
    for (id, prior) in history {
        if let Some(next) = active.get(id) {
            ensure!(
                !next.assigned
                    && next.revision > prior.revision
                    && next.app == prior.app
                    && next.custody == prior.custody,
                "当前目录和历史版本不一致"
            );
        } else {
            ensure!(retired.contains(id), "历史版本缺少对应的删除标记");
        }
    }
    Ok(
        json!({"providers":active.len(),"assigned":assigned,"account_refs":accounts.len(),
        "retired":retired.len(),"history":rows.len()-active.len()-retired.len()}),
    )
}

/// Only active local references must still resolve. Historical entries can
/// refer to retired accounts and are rechecked by the normal revert workflow.
pub(super) fn references(rows: &[Row], accounts: &Value) -> Result<()> {
    let mut public = BTreeMap::new();
    for a in accounts["accounts"].as_array().context("账号列表不可用")? {
        let id = a["id"].as_str().context("无效账号标识")?;
        ensure!(public.insert(id, a).is_none(), "账号标识冲突");
    }
    for row in rows {
        let Row::Current { provider: p } = row else {
            continue;
        };
        if p.assigned {
            continue;
        }
        let account = public
            .get(p.account_id.as_str())
            .context("供应商关联账号不存在")?;
        let kind = p.route().context("应用与协议或托管位置不匹配")?.kind();
        ensure!(
            account["app"] == p.app && account["kind"] == kind && account["custody"] == p.custody,
            "供应商与当前账号授权范围不一致"
        );
    }
    Ok(())
}
