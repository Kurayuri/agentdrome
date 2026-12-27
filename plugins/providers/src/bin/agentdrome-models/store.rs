use super::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::{collections::BTreeMap, path::Path};

fn open(dir: &Path, write: bool) -> Result<Connection> {
    let path = dir.join("models.sqlite3");
    let db = if write {
        Connection::open(path)?
    } else if path.try_exists()? {
        return Ok(Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?);
    } else {
        Connection::open_in_memory()?
    };
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS discoveries(
        provider TEXT PRIMARY KEY,namespace TEXT,revision INTEGER,account_revision INTEGER,
        checked_at INTEGER,models TEXT NOT NULL
    ); CREATE TABLE IF NOT EXISTS aliases(
        namespace TEXT,model TEXT,alias TEXT NOT NULL,PRIMARY KEY(namespace,model)
    );",
    )?;
    Ok(db)
}

fn read(
    db: &Connection,
    p: &Provider,
    account_revision: Option<u64>,
) -> Result<Option<(i64, Vec<Model>)>> {
    let Some(account) = account_revision else {
        return Ok(None);
    };
    let value:Option<(i64,String)>=db.query_row(
        "SELECT checked_at,models FROM discoveries WHERE provider=?1 AND namespace=?2 AND revision=?3 AND account_revision=?4",
        params![p.id,p.namespace(),p.revision,account],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
    value
        .map(|(at, data)| Ok((at, serde_json::from_str(&data)?)))
        .transpose()
}

pub fn save(dir: &Path, p: &Provider, account: u64, models: &[Model]) -> Result<i64> {
    let mut db = open(dir, true)?;
    let tx = db.transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO discoveries VALUES(?1,?2,?3,?4,unixepoch(),?5)",
        params![
            p.id,
            p.namespace(),
            p.revision,
            account,
            serde_json::to_string(models)?
        ],
    )?;
    let (at, verified) = read(&tx, p, Some(account))?.context("未能回读模型目录")?;
    ensure!(verified == models, "模型目录回读不一致");
    tx.commit()?;
    Ok(at)
}

fn names(db: &Connection, p: &Provider) -> Result<BTreeMap<String, String>> {
    let mut stmt = db.prepare("SELECT model,alias FROM aliases WHERE namespace=?1")?;
    Ok(stmt
        .query_map([p.namespace()], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

fn catalog(db: &Connection, p: &Provider, account: Option<u64>) -> Result<Vec<Value>> {
    let mut all = BTreeMap::new();
    let aliases = names(db, p)?;
    let mut item = |model: Model, at: Option<i64>| {
        let key = model.model_id.clone();
        let mut value = json!(model);
        let alias = aliases.get(&key);
        value["name"] = json!(alias.unwrap_or(&key));
        if let Some(name) = alias {
            value["alias"] = json!(name)
        }
        value["provider_id"] = json!(p.id);
        value["provider_name"] = json!(p.name);
        value["provider_revision"] = json!(p.revision);
        value["app"] = json!(p.app);
        value["protocol"] = json!(p.protocol);
        value["configured"] = json!(key == p.model);
        value["source"] = if let Some(at) = at {
            value["checked_at"] = json!(at);
            json!("discovered")
        } else {
            json!("configured")
        };
        all.insert(key, value);
    };
    item(
        Model {
            model_id: p.model.clone(),
            capabilities: BTreeSet::new(),
            input_limit: None,
            output_limit: None,
        },
        None,
    );
    if let Some((at, models)) = read(db, p, account)? {
        for model in models {
            item(model, Some(at));
        }
    }
    Ok(all.into_values().collect())
}

pub fn list(dir: &Path, call: &Call, directory: &Directory) -> Result<Value> {
    let db = open(dir, false)?;
    let q = call.input["query"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let offset = call.input["offset"].as_u64().unwrap_or_default() as usize;
    let limit = call.input["limit"].as_u64().unwrap_or(200) as usize;
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut group_sizes: BTreeMap<String, usize> = BTreeMap::new();
    let mut total = 0;
    let mut rows = Vec::new();
    for p in &directory.providers {
        if call.input["provider_id"]
            .as_str()
            .is_some_and(|id| id != p.id)
        {
            continue;
        }
        for value in catalog(&db, p, directory.authorized(p, call))? {
            if !["provider_name", "name", "protocol", "model_id", "app"]
                .iter()
                .any(|key| {
                    value[key]
                        .as_str()
                        .is_some_and(|v| v.to_lowercase().contains(&q))
                })
            {
                continue;
            }
            total += 1;
            let name = value["name"].as_str().context("缺少模型名")?.to_string();
            *group_sizes.entry(name.clone()).or_default() += 1;
            if total <= offset || rows.len() >= limit {
                continue;
            }
            groups
                .entry(name)
                .or_default()
                .push(json!({"provider_id":p.id,"model_id":value["model_id"],"app":p.app}));
            rows.push(value);
        }
    }
    let groups = groups
        .into_iter()
        .map(|(name, members)| json!({"name":name,"members":members,"total":group_sizes[&name]}))
        .collect::<Vec<_>>();
    Ok(
        json!({"models":rows,"groups":groups,"total":total,"has_more":total>offset.saturating_add(rows.len()),"failover":false}),
    )
}

pub fn alias(dir: &Path, call: &Call, directory: &Directory) -> Result<Value> {
    let mut db = open(dir, call.phase == Phase::Apply)?;
    let p = directory.get(call)?;
    let raw = call.input["model_id"].as_str().context("缺少上游模型 ID")?;
    let alias = call.input["alias"].as_str().context("缺少模型别名")?.trim();
    ensure!(
        alias.len() <= 256
            && alias
                .chars()
                .all(|c| c.is_alphanumeric() || " ()-_:./".contains(c)),
        "模型别名无效"
    );
    let tx = db.transaction()?;
    let rows = catalog(&tx, p, directory.authorized(p, call))?;
    let item = rows
        .iter()
        .find(|m| m["model_id"] == raw)
        .context("模型已改变，请刷新目录")?;
    let next = (!alias.is_empty()).then_some(alias);
    let plan = json!({"provider_id":p.id,"provider_revision":p.revision,"model_id":raw,
        "previous":item["alias"],"next":next,"failover":false});
    if call.phase == Phase::Preview {
        return Ok(plan);
    }
    ensure!(
        call.preview.as_ref() == Some(&plan),
        "模型目录已变化，请重新预览"
    );
    if let Some(alias) = next {
        tx.execute(
            "INSERT OR REPLACE INTO aliases VALUES(?1,?2,?3)",
            params![p.namespace(), raw, alias],
        )?;
    } else {
        tx.execute(
            "DELETE FROM aliases WHERE namespace=?1 AND model=?2",
            params![p.namespace(), raw],
        )?;
    }
    ensure!(
        names(&tx, p)?.get(raw).map(String::as_str) == next,
        "模型别名回读不一致"
    );
    tx.commit()?;
    Ok(plan)
}
