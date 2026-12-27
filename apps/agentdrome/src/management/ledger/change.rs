use super::*;

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    name: String,
    generation: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Maintenance {
    app: String,
    source: String,
    channel: String,
    from: i64,
    to: i64,
    retain_days: i64,
    generation: u64,
    stamp: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Retry {
    app: String,
    generation: u64,
    id: u64,
    at: u64,
    position: u64,
    lane: String,
}

enum Binding {
    Archive,
    Maintenance(String),
    Retry(Value),
}

pub(super) struct Write {
    generation: u64,
    req: Invoke,
    plugin: &'static str,
    binding: Binding,
}

impl Write {
    fn build(action: &str, input: Value) -> Outcome<Self> {
        let (generation, req, binding) = match action {
            "ledger.backup" | "ledger.recover" => {
                let a: Archive = decode(input)?;
                if !valid_name(&a.name) {
                    return Err(invalid());
                }
                let capability = if action == "ledger.backup" {
                    "telemetry.backup"
                } else {
                    "telemetry.recover"
                };
                (
                    a.generation,
                    Invoke::new(capability, json!({"name":a.name})),
                    Binding::Archive,
                )
            }
            "ledger.compact" | "ledger.purge" => {
                let m: Maintenance = decode(input)?;
                const DAY: i64 = 86_400;
                source_id(&m.source)?;
                if !matches!(m.channel.as_str(), "sessions" | "gateway")
                    || m.from < 0
                    || m.to <= m.from
                    || m.to - m.from > 366 * DAY
                    || m.from % DAY != 0
                    || m.to % DAY != 0
                    || !(1..=36500).contains(&m.retain_days)
                    || !project::hex(&json!(m.stamp), 32)
                {
                    return Err(invalid());
                }
                let mode = if action == "ledger.compact" {
                    "compact"
                } else {
                    "purge"
                };
                // The local ledger uses a global capability. An explicit app
                // and source are filters in its typed payload, never RPC routes.
                let req = Invoke::new(
                    "telemetry.maintain",
                    json!({"mode":mode,"node":m.source,
                    "app":m.app,"channel":m.channel,"from":m.from,"to":m.to,"retain_days":m.retain_days}),
                );
                (m.generation, req, Binding::Maintenance(m.stamp))
            }
            "ledger.retry" => {
                let r: Retry = decode(input)?;
                if !(1..1 << 53).contains(&r.id) || r.at >= 1 << 53 || r.position >= 1 << 53 {
                    return Err(invalid());
                }
                let selected = json!({"id":r.id,"lane":r.lane,"at":r.at,"position":r.position});
                if project::lane(&selected["lane"]).map_err(|_| invalid())? == "gateway" {
                    return Err(invalid());
                }
                (
                    r.generation,
                    Invoke::new("telemetry.retry", json!({"id":r.id})).app(r.app),
                    Binding::Retry(selected),
                )
            }
            _ => return Err(invalid()),
        };
        let plugin = if matches!(binding, Binding::Retry(_)) {
            "sync"
        } else {
            "telemetry"
        };
        Ok(Self {
            generation,
            req,
            binding,
            plugin,
        })
    }

    pub(super) fn parse(ctx: &Context<'_>, input: Value) -> Outcome<Self> {
        let write = Self::build(ctx.action.id, input)?;
        match &write.binding {
            Binding::Maintenance(_) => {
                check_app(ctx, write.req.input["app"].as_str().ok_or_else(invalid)?)?
            }
            Binding::Retry(_) => check_app(ctx, &write.req.app)?,
            Binding::Archive => {}
        }
        Ok(write)
    }

    async fn verify(&self, ctx: &Context<'_>) -> Outcome<()> {
        let core = &ctx.app.core;
        if self.generation != core.generation().await {
            return Err(changed());
        }
        if let Binding::Retry(expected) = &self.binding {
            for (op, effect) in [
                ("telemetry.ingest", Effect::Write),
                ("telemetry.compare", Effect::Read),
            ] {
                let req = Invoke::new(op, json!({})).app(&self.req.app);
                let (id, builtin) = core
                    .managed_resolution(&req, self.generation, effect)
                    .await
                    .map_err(|_| unavailable())?;
                if id != "telemetry" || !builtin {
                    return Err(unavailable());
                }
            }
            let after = expected["id"].as_u64().ok_or_else(invalid)? - 1;
            let data = inspect::conflicts(ctx, self.generation, after).await?;
            let row = &data["items"][0];
            if project::scalars(row, &["id", "at", "position", "lane"]) != *expected {
                return Err(changed());
            }
        }
        Ok(())
    }

    pub(super) async fn preview(&self, ctx: &Context<'_>) -> Outcome<Plan> {
        self.verify(ctx).await?;
        let raw = ctx
            .app
            .core
            .builtin_preview(&self.req, self.plugin, self.generation, Effect::Write)
            .await
            .map_err(|_| changed())?;
        let review = self.review(&ctx.app.core.node.id, &raw)?;
        Ok(Plan::new(review, raw))
    }

    fn review(&self, node: &str, raw: &Value) -> Outcome<Value> {
        let mut review = match &self.binding {
            Binding::Archive => archive(&self.req, raw, false)?,
            Binding::Maintenance(stamp) => {
                if raw["ledger_snapshot"] != *stamp {
                    return Err(changed());
                }
                maintenance(&self.req, raw, false)?
            }
            Binding::Retry(selected) => {
                let mut review = retry(selected, raw)?;
                review["app"] = json!(self.req.app);
                review
            }
        };
        review["target_node"] = json!(node);
        review["plugin"] = json!(self.plugin);
        review["generation"] = json!(self.generation);
        Ok(review)
    }

    pub(super) async fn apply(self, ctx: &Context<'_>, raw: Value) -> Outcome<Value> {
        self.verify(ctx).await?;
        if self.review(&ctx.app.core.node.id, &raw)?["safe"] != true {
            return Err(changed());
        }
        let result = ctx
            .app
            .core
            .builtin_apply(
                &self.req,
                self.plugin,
                self.generation,
                Effect::Write,
                &raw,
                || permit(ctx, true),
            )
            .await
            .map_err(|e| match e.code.as_str() {
                "conflict" => changed(),
                "forbidden" | "reauthentication_required" => e,
                _ => uncertain(),
            })?;
        self.receipt(raw, result)
    }

    fn receipt(&self, mut raw: Value, result: Value) -> Outcome<Value> {
        if let Binding::Retry(selected) = &self.binding {
            if result["id"] != selected["id"]
                || result["status"] != "ok"
                || result["superseded"] != raw["superseded"]
            {
                return Err(uncertain());
            }
            return Ok(json!({"id":selected["id"],"lane":selected["lane"],
                "superseded":result["superseded"]==true,"status":"ok"}));
        }
        // Both archive operations and maintenance re-read the target in the
        // owner's transaction. Only the verification flag may have changed.
        raw["verified"] = json!(true);
        if result != raw {
            return Err(uncertain());
        }
        match self.binding {
            Binding::Archive => archive(&self.req, &result, true),
            _ => maintenance(&self.req, &result, true),
        }
        .map_err(|_| uncertain())
    }
}

fn archive(req: &Invoke, row: &Value, verified: bool) -> Outcome<Value> {
    let recover = req.capability == "telemetry.recover";
    let counts = &row["counts"];
    let records = row["records"].as_u64().ok_or_else(changed)?;
    let count = |data: &Value, fields: &[&str]| {
        fields
            .iter()
            .try_fold(0_u64, |sum, &k| sum.checked_add(data[k].as_u64()?))
    };
    if row["name"] != req.input["name"]
        || row["operation"] != req.capability
        || !project::hex(&row["sha256"], 64)
        || !project::hex(&row["receipt"], 64)
        || !row["source_node"]
            .as_str()
            .is_some_and(|s| source_id(s).is_ok())
        || !counts["nodes"].as_u64().is_some_and(|n| n <= records)
        || count(counts, &["details", "gateway", "days", "observations"])
            .and_then(|n| n.checked_add(counts.get("retired").map_or(Some(0), Value::as_u64)?))
            != Some(records)
        || (recover
            && (count(row, &["inserted", "duplicates", "conflicts"]) != Some(records)
                || !project::hex(&row["merged_sha256"], 64)))
        || row["verified"] != verified
        || row["safe"] != (!recover || row["conflicts"] == 0)
    {
        return Err(changed());
    }
    let mut public = project::scalars(
        row,
        &[
            "name",
            "operation",
            "source_node",
            "snapshot",
            "ledger_snapshot",
            "records",
            "sha256",
            "safe",
            "verified",
            "inserted",
            "duplicates",
            "conflicts",
            "merged_sha256",
            "receipt",
        ],
    );
    public["counts"] = project::scalars(
        &row["counts"],
        &[
            "details",
            "gateway",
            "days",
            "observations",
            "retired",
            "nodes",
            "native_history",
            "estimated",
            "recorded",
            "unknown",
            "v2",
        ],
    );
    if !verified {
        public["impact"] = json!(if !recover {
            "保存本机完整账本，涵盖所有来源、应用、排除项、去重标记和配额。文件只留在目标本机，不覆盖同名备份。"
        } else if row["safe"] == true {
            "仅补齐缺失记录，保留来源归属和现有记录。不会恢复已清理或压缩的明细。"
        } else {
            "存在冲突，整批停止。请核对备份与目标账本。"
        });
    }
    Ok(public)
}

fn maintenance(req: &Invoke, row: &Value, verified: bool) -> Outcome<Value> {
    let scope = &req.input;
    if scope
        .as_object()
        .ok_or_else(invalid)?
        .iter()
        .any(|(k, v)| row[k] != *v)
        || row["verified"] != verified
        || !row["reason"].is_string()
        || row["safe"] != (row["reason"] == "")
        || !project::hex(&row["receipt"], 64)
        || ["details", "days", "observations", "rollups"]
            .iter()
            .any(|&key| !row[key].is_u64())
    {
        return Err(changed());
    }
    let mut public = project::scalars(
        row,
        &[
            "mode",
            "node",
            "app",
            "channel",
            "from",
            "to",
            "retain_days",
            "safe",
            "verified",
            "details",
            "days",
            "observations",
            "rollups",
            "receipt",
            "ledger_snapshot",
        ],
    );
    public["reason"] = row["reason"].clone();
    for part in ["before", "after"] {
        public[part] = project::totals(&row[part])?;
    }
    if !verified {
        public["impact"] = json!(if row["safe"] == false {
            "所选范围无法安全处理，目标账本保持不变。"
        } else if row["mode"] == "compact" {
            "不可撤销。用 UTC 日汇总替代选定明细，保留配额及去重标记。后续补传不会恢复这些明细。"
        } else {
            "不可撤销。永久删除选定明细和日汇总，保留配额及去重标记。后续补传不会恢复这些记录。"
        });
    }
    Ok(public)
}

fn retry(selected: &Value, raw: &Value) -> Outcome<Value> {
    if raw["id"] != selected["id"]
        || raw["lane"] != selected["lane"]
        || !project::hex(&raw["digest"], 64)
        || !raw["original"].is_object()
    {
        return Err(changed());
    }
    let mut public = selected.clone();
    public["safe"] = json!(true);
    public["digest"] = raw["digest"].clone();
    public["impact"] = json!(if raw["superseded"] == true {
        "目标已有更高修订。只移除已被替代的隔离项，不追加投递。"
    } else {
        "仅重试这条记录的本机入账。若原批次需补传，仅按原配对身份投递。不重新扫描或查询配额。"
    });
    Ok(public)
}
