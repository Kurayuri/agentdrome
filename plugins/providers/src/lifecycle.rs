//! Portable, inactive provider metadata and local configuration history.
//! Import never activates a provider, attaches an existing API key, or opts
//! into billing queries. Applying a historical version issues a new revision.
use crate::catalog::{self, BalanceMethod, Edit, Provider};
use agentdrome_native_spec::{Api, lookup};
use agentdrome_plugin_sdk::{Call, Context, Phase};
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use uuid::Uuid;

pub fn search(mut rows: Vec<Provider>, input: &Value) -> Vec<Provider> {
    if let Some(q) = input["query"]
        .as_str()
        .map(|q| q.trim().to_lowercase())
        .filter(|q| !q.is_empty())
    {
        rows.retain(|p| {
            [&p.name, &p.model, &p.protocol, &p.app, &p.id, &p.base_url]
                .iter()
                .any(|s| s.to_lowercase().contains(&q))
        });
    }
    match input["sort"].as_str() {
        Some("name") => rows.sort_by_cached_key(|p| p.name.to_lowercase()),
        Some("model") => rows.sort_by_cached_key(|p| p.model.to_lowercase()),
        Some("app") => rows.sort_by(|a, b| a.app.cmp(&b.app)),
        Some("revision") => rows.sort_by_key(|p| p.revision),
        _ => (),
    }
    if input["descending"] == true {
        rows.reverse()
    }
    rows
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Portable {
    name: String,
    app: String,
    protocol: String,
    model: String,
    base_url: String,
}

impl Portable {
    fn from(p: &Provider) -> Self {
        Self {
            name: p.name.clone(),
            app: p.app.clone(),
            protocol: p.protocol.clone(),
            model: p.model.clone(),
            base_url: p.base_url.clone(),
        }
    }

    fn id(&self) -> Result<String> {
        let mut hash = Sha256::new();
        hash.update(b"agentdrome.providers.v1\0");
        hash.update(serde_json::to_vec(self)?);
        let bytes: [u8; 16] = hash.finalize()[..16].try_into()?;
        Ok(Uuid::from_bytes(bytes).to_string())
    }

    fn validate(&self) -> Result<()> {
        for value in [&self.name, &self.model, &self.base_url] {
            let lower = value.to_ascii_lowercase();
            ensure!(
                ![
                    "bearer ",
                    "authorization:",
                    "api_key=",
                    "api-key=",
                    "token=",
                    "sk-"
                ]
                .iter()
                .any(|pattern| lower.contains(pattern)),
                "请移除疑似密钥后再传输配置"
            );
        }
        let edit = Edit {
            id: None,
            name: self.name.clone(),
            app: self.app.clone(),
            protocol: self.protocol.clone(),
            account_id: "unbound".into(),
            model: self.model.clone(),
            base_url: self.base_url.clone(),
            balance_method: BalanceMethod::None,
        };
        let kind = edit.route()?.kind();
        let p = edit.prepare(
            &json!({"id":"unbound","app":self.app,"kind":kind,"custody":"local"}),
            None,
        )?;
        ensure!(p.base_url == self.base_url, "请使用规范化的供应商地址");
        Ok(())
    }
}

pub(super) fn validate_transfer(p: &Provider) -> Result<()> {
    Portable::from(p).validate()
}

fn scoped(call: &Call, p: &Provider) -> Result<()> {
    ensure!(
        !p.assigned && (call.app.is_empty() || call.app == p.app),
        "请在供应商所属应用的来源端操作"
    );
    Ok(())
}

pub fn export(db: &Connection, call: &Call) -> Result<Value> {
    let mut records = Vec::new();
    for id in call.input["ids"].as_array().context("请选择供应商")? {
        let p = catalog::get(db, id.as_str().context("invalid provider ID")?)?;
        scoped(call, &p)?;
        let item = Portable::from(&p);
        item.validate()?;
        records.push(item);
    }
    Ok(json!({"schema":1,"records":records}))
}

pub fn import(ctx: &mut Context, db: &mut Connection, call: &Call) -> Result<Value> {
    let rows: Vec<Portable> =
        serde_json::from_value(call.input["records"].clone()).context("无法读取供应商清单")?;
    ensure!(
        call.input["schema"] == 1 && (1..=100).contains(&rows.len()),
        "供应商清单版本或条数不受支持"
    );
    let mut seen: HashSet<_> = catalog::retired(db)?.into_iter().collect();
    for item in catalog::list(db, "")? {
        seen.insert(item.id.clone());
        if !item.assigned {
            seen.insert(Portable::from(&item).id()?);
        }
    }
    let mut records = Vec::new();
    let mut skipped = 0;
    for item in rows {
        ensure!(
            call.app.is_empty() || item.app == call.app,
            "目标应用不一致"
        );
        item.validate()?;
        let id = item.id()?;
        if !seen.insert(id.clone()) {
            skipped += 1;
            continue;
        }
        let mut draft = json!(item);
        draft["id"] = json!(id);
        records.push(draft);
    }
    let plan = json!({"records":records,"insert":records.len(),"skipped":skipped,
        "message":"新增未授权的本机账号和供应商。不会导入密钥、登录信息、节点授权、余额查询或启动选择。"});
    if call.phase == Phase::Preview {
        return Ok(plan);
    }
    ensure!(
        call.preview.as_ref() == Some(&plan),
        "目录已变化，请重新预览"
    );
    let mut command = call.clone();
    command.input = json!({"records":records});
    let mut report = super::import(ctx, db, &command)?;
    report["skipped"] = json!(skipped);
    Ok(report)
}

pub fn copy(ctx: &mut Context, db: &mut Connection, call: &Call) -> Result<Value> {
    let source = catalog::get(db, call.input["id"].as_str().context("请选择来源供应商")?)?;
    ensure!(!source.assigned, "无法复用节点分配的供应商");
    ensure!(source.route().is_some(), "应用与协议不匹配");
    let id = call.input["account_id"]
        .as_str()
        .context("请选择目标账号")?;
    let account = ctx.call("account.get", json!({"id":id}))?;
    let app = account["app"].as_str().context("无效目标账号")?;
    let target = lookup(app).context("目标应用不支持此协议")?;
    let protocol = if target.route(&source.protocol).is_some() {
        source.protocol.as_str()
    } else {
        target
            .direct
            .map(Api::protocol)
            .context("目标应用不支持此协议")?
    };
    let edit = Edit {
        id: None,
        account_id: id.into(),
        app: app.into(),
        protocol: protocol.into(),
        name: call.input["name"].as_str().unwrap_or(&source.name).into(),
        model: call.input["model"].as_str().unwrap_or(&source.model).into(),
        base_url: call.input["base_url"]
            .as_str()
            .unwrap_or(&source.base_url)
            .into(),
        balance_method: BalanceMethod::None,
    };
    let mut next = edit.prepare(&account, None)?;
    let plan = json!({"source":source,"next":next,"account_revision":account["revision"],
        "message":"请核对目标应用的协议、地址和账号。复用公开配置不会复制密钥、余额选项或启用供应商。"});
    if call.phase == Phase::Preview {
        return Ok(plan);
    }
    ensure!(
        call.preview.as_ref() == Some(&plan),
        "供应商或账号已变化，请重新预览"
    );
    next.id = Uuid::new_v4().to_string();
    catalog::commit(db, None, &next, "copy")?;
    Ok(json!(next))
}

pub(super) fn has_history(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='history')",
        [],
        |r| r.get(0),
    )?)
}

pub fn history(db: &Connection, call: &Call) -> Result<Value> {
    let mut backups = Vec::new();
    if has_history(db)? {
        let mut query = db.prepare(
            "SELECT data,saved_at,reason FROM history WHERE (?1 IS NULL OR id=?1)
            ORDER BY saved_at DESC,rowid DESC",
        )?;
        let mut rows = query.query([call.input["id"].as_str()])?;
        while let Some(row) = rows.next()? {
            let p: Provider = serde_json::from_str(&row.get::<_, String>(0)?)?;
            if !call.app.is_empty() && p.app != call.app {
                continue;
            }
            backups.push(
                json!({"provider":p,"at":row.get::<_,i64>(1)?,"reason":row.get::<_,String>(2)?}),
            );
            if backups.len() >= call.input["limit"].as_u64().unwrap_or(50) as usize {
                break;
            }
        }
    }
    Ok(json!({"backups":backups}))
}

pub fn revert(ctx: &mut Context, db: &mut Connection, call: &Call) -> Result<Value> {
    let id = call.input["id"].as_str().context("请选择供应商")?;
    let revision = call.input["revision"].as_u64().context("请选择历史版本")?;
    ensure!(has_history(db)?, "没有可恢复的版本");
    let body: String = db
        .query_row(
            "SELECT data FROM history WHERE id=?1 AND revision=?2",
            params![id, revision],
            |r| r.get(0),
        )
        .optional()?
        .context("未找到历史版本")?;
    let saved: Provider = serde_json::from_str(&body)?;
    scoped(call, &saved)?;
    ensure!(
        saved.id == id && saved.revision == revision,
        "备份标识不一致"
    );
    let retired = catalog::retired(db)?.iter().any(|item| item == id);
    let previous = if retired {
        None
    } else {
        Some(catalog::get(db, id)?)
    };
    let edit: Edit = serde_json::from_value(json!({"id":id,"name":saved.name,"app":saved.app,
        "protocol":saved.protocol,"base_url":saved.base_url,"model":saved.model,"account_id":saved.account_id,
        "balance_method":saved.balance_method}))?;
    let account = ctx.call("account.get", json!({"id":saved.account_id}))?;
    let mut next = edit.prepare(&account, previous.as_ref())?;
    ensure!(next.custody == saved.custody, "账号托管位置已改变");
    if retired {
        let latest: u64 =
            db.query_row("SELECT max(revision) FROM history WHERE id=?1", [id], |r| {
                r.get(0)
            })?;
        next.revision = latest.checked_add(1).context("历史版本号已溢出")?;
    }
    let plan = json!({"previous":previous,"next":next,"restore_revision":revision,
        "account_revision":account["revision"],"message":"恢复目录会签发新修订。请在需要使用的节点重新启用供应商。"});
    if call.phase == Phase::Preview {
        return Ok(plan);
    }
    ensure!(
        call.preview.as_ref() == Some(&plan),
        "供应商或账号已变化，请重新预览"
    );
    catalog::commit(db, previous.as_ref(), &next, "revert")?;
    Ok(json!(next))
}
