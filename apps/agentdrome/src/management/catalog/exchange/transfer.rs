use super::*;
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    items: Vec<Target>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    schema: u8,
    records: Vec<Record>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    name: String,
    model: String,
    app: String,
    protocol: String,
    base_url: String,
}

impl Bundle {
    fn checked(self, app: &str) -> Outcome<Value> {
        if self.schema != 1
            || !(1..=100).contains(&self.records.len())
            || self.records.iter().any(|r| {
                r.app != app
                    || if r.protocol == "native" {
                        !r.base_url.is_empty()
                    } else {
                        providers::address(app, &r.protocol, &r.base_url).is_err()
                    }
            })
        {
            return Err(invalid());
        }
        Ok(json!(self))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CopyTo {
    source: Target,
    account_id: Uuid,
    account_revision: u64,
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Native {
    account_id: Uuid,
    account_revision: u64,
    name: String,
    model: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Alias {
    source: Target,
    model_id: String,
    alias: String,
}

const PORTABLE: &[&str] = &["name", "app", "protocol", "base_url", "model"];

pub(super) async fn query(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Value> {
    match ctx.action.id {
        "exchange.presets" => {
            empty(&input)?;
            let data = read(ctx, "presets", "provider.presets", json!({}), generation).await?;
            let presets: Vec<_> = rows(&data, "presets")?
                .iter()
                .filter(|p| p["app"] == ctx.scope.app)
                .map(|p| fields(p, &["name", "app", "protocol", "base_url"]))
                .collect();
            Ok(json!({"presets":presets}))
        }
        "exchange.export" => {
            let Export { items } = decode(input)?;
            let ids: Vec<_> = items.iter().map(|item| item.id).collect();
            if !(1..=100).contains(&items.len())
                || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
            {
                return Err(invalid());
            }
            let data = read(ctx, "providers", "provider.list", json!({}), generation).await?;
            let directory = rows(&data, "providers")?;
            let expected = items
                .iter()
                .map(|item| {
                    directory
                        .iter()
                        .find(|p| {
                            local(p, &ctx.scope.app)
                                && p["id"] == json!(item.id)
                                && p["revision"] == item.revision
                        })
                        .map(|p| fields(p, PORTABLE))
                        .ok_or_else(changed)
                })
                .collect::<Outcome<Vec<_>>>()?;
            let bundle = read(
                ctx,
                "providers",
                "provider.export",
                json!({"ids":ids}),
                generation,
            )
            .await?;
            if bundle != json!({"schema":1,"records":expected}) {
                return Err(changed());
            }
            decode::<Bundle>(bundle)?.checked(&ctx.scope.app)
        }
        _ => Err(invalid()),
    }
}

pub(super) async fn prepare(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Command> {
    let (plugin, method, args, expected) = match ctx.action.id {
        "exchange.import" => (
            "providers",
            "provider.import",
            decode::<Bundle>(input)?.checked(&ctx.scope.app)?,
            Value::Null,
        ),
        "exchange.copy" => {
            let CopyTo {
                source,
                account_id,
                account_revision,
                name,
            } = decode(input)?;
            let source = provider(ctx, &source, generation).await?;
            let mut target = fields(&source, PORTABLE);
            target["account_id"] = json!(account_id);
            target["name"] = json!(name.trim());
            if authorized(ctx, &target, generation).await? != account_revision {
                return Err(changed());
            }
            (
                "providers",
                "provider.copy",
                json!({"id":source["id"],"account_id":account_id,"name":target["name"]}),
                json!({"source":source,"account_revision":account_revision,"target":target}),
            )
        }
        "exchange.native" => {
            let Native {
                account_id,
                account_revision,
                name,
                model,
            } = decode(input)?;
            agentdrome_platform::launch::validate_provider_model(&model).map_err(|_| invalid())?;
            let target = json!({"app":ctx.scope.app,"protocol":"native","account_id":account_id,"model":model,"name":name.trim(),"base_url":""});
            if authorized(ctx, &target, generation).await? != account_revision {
                return Err(changed());
            }
            (
                "providers",
                "provider.save",
                target.clone(),
                json!({"account_revision":account_revision,"target":target}),
            )
        }
        "exchange.remove" => {
            let row = provider(ctx, &decode(input)?, generation).await?;
            if row["protocol"] != "native" {
                return Err(invalid());
            }
            if selection::current(ctx, generation).await?["provider_id"] == row["id"] {
                return Err(changed());
            }
            ("providers", "provider.remove", json!({"id":row["id"]}), row)
        }
        "exchange.alias" => {
            let Alias {
                source,
                model_id,
                alias,
            } = decode(input)?;
            let row = provider(ctx, &source, generation).await?;
            (
                "models",
                "model.alias",
                json!({"provider_id":row["id"],"model_id":model_id,"alias":alias}),
                row,
            )
        }
        _ => return Err(invalid()),
    };
    Ok(Command {
        write: Write::new(ctx, plugin, method, args, generation),
        expected,
    })
}

pub(super) fn review(ctx: &Context<'_>, expected: &Value, draft: &Value) -> Outcome<Value> {
    match ctx.action.id {
        "exchange.import" => {
            let records: Vec<_> = rows(draft, "records")?
                .iter()
                .map(|p| fields(p, PORTABLE))
                .collect();
            if records.iter().any(|row| row["app"] != ctx.scope.app) {
                return Err(changed());
            }
            Ok(
                json!({"records":records,"insert":draft["insert"],"skipped":draft["skipped"],
                "impact":"仅新增未授权的本机记录，没有密钥、登录或启用选择。",
                "recovery":"可逐个移除新增供应商，再清理无引用的账号。"}),
            )
        }
        "exchange.copy" | "exchange.native" => {
            let next = &draft["next"];
            let mut target = fields(next, PORTABLE);
            target["account_id"] = next["account_id"].clone();
            if !local(next, &ctx.scope.app)
                || draft["account_revision"] != expected["account_revision"]
                || target != expected["target"]
                || !draft["previous"].is_null()
                || (ctx.action.id == "exchange.copy"
                    && public(&draft["source"]) != expected["source"])
            {
                return Err(changed());
            }
            Ok(
                json!({"source":expected["source"],"after":target,"account_revision":draft["account_revision"],
                "impact":"复用本机账号，不复制凭据或启用新选择。",
                "recovery":"可在目录中移除新增供应商。"}),
            )
        }
        "exchange.alias"
            if draft["provider_id"] == expected["id"]
                && draft["provider_revision"] == expected["revision"]
                && draft["failover"] == false =>
        {
            Ok(
                json!({"provider":expected["name"],"model_id":draft["model_id"],
                "before":draft["previous"],"after":draft["next"],"impact":"只更改目录显示名，不修改上游模型 ID 或路由。","recovery":"清空别名恢复模型 ID。"}),
            )
        }
        "exchange.remove" if public(&draft["remove"]) == *expected => Ok(json!({"remove":expected,
            "impact":"仅删除订阅供应商定义，保留账号和登录。引用该修订的旧备份不能再次启用。",
            "recovery":"重新登记会生成新的供应商编号。"})),
        _ => Err(changed()),
    }
}

pub(super) fn verified(ctx: &Context<'_>, draft: &Value, result: &Value) -> Outcome<Value> {
    match ctx.action.id {
        "exchange.import"
            if result["inserted"] == draft["insert"]
                && result["skipped"] == draft["skipped"]
                && result["duplicates"] == 0 =>
        {
            Ok(fields(result, &["inserted", "skipped"]))
        }
        "exchange.copy" | "exchange.native" if local(result, &ctx.scope.app) => {
            let mut expected = public(&draft["next"]);
            let id = decode::<Uuid>(result["id"].clone()).map_err(|_| uncertain())?;
            expected["id"] = json!(id);
            if expected != public(result) {
                return Err(uncertain());
            }
            Ok(expected)
        }
        "exchange.alias" if result == draft => {
            Ok(fields(result, &["provider_id", "model_id", "next"]))
        }
        "exchange.remove" if result["removed"] == draft["remove"]["id"] => {
            Ok(fields(result, &["removed"]))
        }
        _ => Err(uncertain()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_records_cannot_select_a_key_or_change_target() {
        let mut bundle = json!({"schema":1,"records":[{"app":"codex","name":"demo","model":"x","protocol":"responses","base_url":"https://demo.invalid"}]});
        let test = |b: Value, app: &str| decode::<Bundle>(b)?.checked(app);
        assert!(test(bundle.clone(), "codex").is_ok());
        assert!(test(bundle.clone(), "agy").is_err());
        bundle["records"][0]["base_url"] = json!("https://demo.invalid/?extra=secret");
        assert!(test(bundle.clone(), "codex").is_err());
        bundle["records"][0]["base_url"] = json!("https://demo.invalid");
        for field in [
            "account_id",
            "api_key",
            "login",
            "assigned",
            "balance_method",
        ] {
            let mut row = bundle.clone();
            row["records"][0][field] = json!("unexpected");
            assert!(test(row, "codex").is_err());
        }
    }
}
