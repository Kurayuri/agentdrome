//! Build exactly one typed operation from a scoped management request. The
//! sync plugin owns buffering, deduplication, backoff and durable collection.
use super::*;
use serde::Serialize;
use std::collections::HashSet;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    id: String,
    revision: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Single {
    app: String,
    generation: u64,
    id: String,
    revision: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    app: String,
    generation: u64,
    targets: Vec<Selection>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sync {
    app: String,
    generation: u64,
}

pub(super) struct Request {
    generation: u64,
    req: Invoke,
    plugin: &'static str,
}

impl Request {
    fn build(action: &str, input: Value) -> Outcome<Self> {
        let (generation, req, plugin) = match action {
            "refresh.query" => {
                let Single {
                    app,
                    generation,
                    id,
                    revision,
                } = decode(input)?;
                if !report::valid_key(&id, &revision) {
                    return Err(invalid());
                }
                (
                    generation,
                    Invoke::new("quota.query", json!({"id":id,"revision":revision})).app(app),
                    "quota",
                )
            }
            "refresh.record" => {
                let Batch {
                    app,
                    generation,
                    targets,
                } = decode(input)?;
                let mut seen = HashSet::new();
                if !(1..=16).contains(&targets.len())
                    || targets
                        .iter()
                        .any(|t| !report::valid_key(&t.id, &t.revision) || !seen.insert(&t.id))
                {
                    return Err(invalid());
                }
                (
                    generation,
                    Invoke::new("telemetry.quota_refresh", json!({"targets":targets})).app(app),
                    "sync",
                )
            }
            "refresh.usage" | "refresh.native" => {
                let Sync { app, generation } = decode(input)?;
                let usage = action == "refresh.usage";
                (
                    generation,
                    Invoke::new("telemetry.sync", json!({"usage":usage,"quota":!usage})).app(app),
                    "sync",
                )
            }
            _ => return Err(invalid()),
        };
        Ok(Self {
            generation,
            req,
            plugin,
        })
    }

    pub(super) fn parse(ctx: &Context<'_>, input: Value) -> Outcome<Self> {
        let request = Self::build(ctx.action.id, input)?;
        check_scope(ctx, &request.req.app)?;
        Ok(request)
    }

    async fn binding(&self, ctx: &Context<'_>) -> Outcome<Value> {
        let g = self.generation;
        if ctx.app.core.generation().await != g {
            return Err(changed());
        }
        if self.plugin == "sync"
            && !read::bundled(ctx, g, "telemetry.ingest", Effect::Write, "telemetry").await
        {
            return Err(unavailable());
        }
        if self.req.capability == "telemetry.sync" {
            let usage = self.req.input["usage"] == true;
            let (name, effect) = if usage {
                ("usage.collect", Effect::Read)
            } else {
                ("quota.collect", Effect::Refresh)
            };
            let mut source = read::resolve(ctx, g, name, effect)
                .await
                .ok_or_else(unavailable)?;
            // A stable native identity is available on some adapters. Never
            // translate an unbound v1 measurement into a selected account.
            if !usage && read::bundled(ctx, g, "quota.targets", Effect::Read, "quota").await {
                source["target"] = read::targets(ctx, g)
                    .await?
                    .into_iter()
                    .find(|row| row["id"] == "native:current")
                    .ok_or_else(changed)?;
            }
            return Ok(source);
        }
        if !read::bundled(ctx, g, "quota.targets", Effect::Read, "quota").await
            || !read::bundled(ctx, g, "quota.query", Effect::Refresh, "quota").await
        {
            return Err(unavailable());
        }
        Ok(Value::Null)
    }

    pub(super) async fn preview(&self, ctx: &Context<'_>) -> Outcome<Plan> {
        let source = self.binding(ctx).await?;
        let raw = ctx
            .app
            .core
            .builtin_preview(&self.req, self.plugin, self.generation, Effect::Refresh)
            .await
            .map_err(|_| changed())?;
        let review = self.review(&ctx.app.core.node.id, &source, &raw)?;
        Ok(Plan::new(review, json!({"source":source,"raw":raw})))
    }

    fn review(&self, node: &str, source: &Value, raw: &Value) -> Outcome<Value> {
        let mut review = json!({"node":node,"app":self.req.app,"instance":"default",
            "generation":self.generation,"plugin":self.plugin});
        if self.plugin == "sync" {
            if raw["app"] != self.req.app || raw["writes_ledger"] != true {
                return Err(changed());
            }
            review["投递"] = json!(if raw["queues_upload"].as_bool().ok_or_else(changed)? {
                "按现有配对加入待传队列"
            } else {
                "仅目标本机账本"
            });
        }
        match self.req.capability.as_str() {
            "quota.query" => {
                let target = report::entry(&raw["target"], node, &self.req.app)?;
                if target["id"] != self.req.input["id"]
                    || target["revision"] != self.req.input["revision"]
                    || raw["network"] != target["available"]
                    || raw["inference"] != false
                {
                    return Err(changed());
                }
                review["target"] = target;
                review["impact"] = json!(if raw["network"] == true {
                    "仅本次联网查询，不发模型请求，不写入历史。"
                } else {
                    "目标不可用。只返回状态，不联网，不写入历史。"
                });
            }
            "telemetry.quota_refresh" => {
                review["所选目标"] = self.batch(raw)?;
                review["impact"] = json!(
                    "仅按所列目标联网，不发模型请求。成功和失败的读数均写入历史。暂存仅重试入账，退避期间跳过。"
                );
            }
            "telemetry.sync" => {
                let usage = self.req.input["usage"] == true;
                if raw["usage"] != usage
                    || raw["quota"] != !usage
                    || (usage && raw["usage_collector"] != source["id"])
                {
                    return Err(changed());
                }
                review["source"] = source.clone();
                review["impact"] = json!(if usage {
                    "按现有游标扫描本机用量并入账，不查询配额，不修改定时计划。"
                } else {
                    "查询执行时的当前原生登录并入账，可能联网，不发模型请求。无稳定身份时读数不关联账号。"
                });
                if source["builtin"] != true {
                    review["warning"] =
                        json!("所选外部采集器以目标用户身份运行。请确认信任此程序。");
                }
            }
            _ => return Err(invalid()),
        }
        Ok(review)
    }

    fn batch(&self, raw: &Value) -> Outcome<Value> {
        let rows = raw["targets"].as_array().ok_or_else(changed)?;
        let requested = self.req.input["targets"].as_array().ok_or_else(changed)?;
        if rows.len() != requested.len() || raw["inference"] != false {
            return Err(changed());
        }
        let mut items = Vec::new();
        for (row, selected) in rows.iter().zip(requested) {
            let target = report::reference(row)?;
            if selected["id"] != target.id || selected["revision"] != target.revision {
                return Err(changed());
            }
            let staged = row["staged"].as_bool().ok_or_else(changed)?;
            let retry_at = row["retry_at"].as_u64();
            let available = row["available"].as_bool().ok_or_else(changed)?;
            if row["network"] != (available && !staged && retry_at.is_none()) {
                return Err(changed());
            }
            let action = if staged {
                "仅重试入账"
            } else if retry_at.is_some() {
                "退避，跳过"
            } else if available {
                "联网并记录"
            } else {
                "记录不可用状态"
            };
            items.push(
                json!({"target":target, "action":action,"status":report::status(&row["status"])}),
            );
        }
        Ok(Value::Array(items))
    }

    pub(super) async fn apply(self, ctx: &Context<'_>, guard: Value) -> Outcome<Value> {
        if self.binding(ctx).await? != guard["source"] {
            return Err(changed());
        }
        let raw = &guard["raw"];
        let result = ctx
            .app
            .core
            .builtin_apply(
                &self.req,
                self.plugin,
                self.generation,
                Effect::Refresh,
                raw,
                || permissions(ctx, true),
            )
            .await
            .map_err(effect_error)?;
        match ctx.action.id {
            "refresh.query" => report::measurement(result, &self.req.app, &raw["target"]),
            "refresh.record" => report::batch(&result, &self.req.app, raw),
            "refresh.usage" => report::sync(&result, &self.req.app, "usage"),
            "refresh.native" => report::sync(&result, &self.req.app, "quota"),
            _ => Err(uncertain()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_fixed_lanes_never_accept_capability_or_implicit_fallback() {
        let common = json!({"app":"codex","generation":2});
        for (name, usage) in [("refresh.usage", true), ("refresh.native", false)] {
            let r = Request::build(name, common.clone()).unwrap();
            assert_eq!(r.req.input, json!({"usage":usage,"quota":!usage}));
            assert_eq!(r.req.capability, "telemetry.sync");
            assert_eq!(r.req.instance, "default");
            assert!(r.req.node.is_empty());
            for key in [
                "node",
                "plugin",
                "capability",
                "usage",
                "quota",
                "source",
                "instance",
                "cursor",
            ] {
                let mut input = common.clone();
                input[key] = json!("override");
                assert!(Request::build(name, input).is_err());
            }
        }
        assert!(Request::build("refresh.query", common.clone()).is_err());
        assert!(Request::build("refresh.record", common).is_err());
    }

    #[test]
    fn batch_is_bounded_unique_and_tied_to_the_selected_revision() {
        let target = json!({"id":"native:current","revision":"a".repeat(64)});
        let make = |targets: Value| json!({"app":"agy","generation":12,"targets":targets});
        let list = (0..17)
            .map(|_| {
                json!({"id":format!("provider:{}",uuid::Uuid::new_v4()),
            "revision":"a".repeat(64)})
            })
            .collect::<Vec<_>>();
        for selection in [
            json!([]),
            json!([target, target]),
            json!(list),
            json!([{"id":"native:current"}]),
            json!([{"id":"native:current","revision":"a".repeat(64),"secret":"value"}]),
        ] {
            assert!(Request::build("refresh.record", make(selection)).is_err());
        }
        Request::build("refresh.record", make(json!(&list[..16]))).unwrap();
        let request = Request::build("refresh.record", make(json!([target]))).unwrap();
        let mut preview = json!({"app":"agy","writes_ledger":true,"queues_upload":false,
            "inference":false,"targets":[{"id":"native:current","revision":"a".repeat(64),
            "status":"ready","available":true,"network":false,"staged":true,"private":"payload"}]});
        let public = request
            .review("home", &Value::Null, &preview)
            .unwrap()
            .to_string();
        assert!(public.contains("仅重试入账") && !public.contains("payload"));
        preview["targets"][0]["network"] = json!(true);
        assert!(request.review("home", &Value::Null, &preview).is_err());
        preview["targets"][0]["staged"] = json!(false);
        preview["targets"][0]["revision"] = json!("b".repeat(64));
        assert!(request.review("home", &Value::Null, &preview).is_err());
    }
}
