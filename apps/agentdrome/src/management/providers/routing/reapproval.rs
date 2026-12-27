//! Reapprove a version change of a bundled gateway with raw-body filters.
//! Only the route generation comes from the operator. Reconstruct the exact
//! old choices locally and compare the complete preview before any write.
use super::{
    Context, Generation, Guard, Outcome, Uuid, Value, Write, changed, decode, fields, invalid,
    json, rows, status,
};
use crate::supervisor::updates::version as release;
use agentdrome_contracts::{Effect, Invoke, valid_id};

#[cfg(test)]
mod tests;

type Check = Box<dyn Fn() -> Outcome<()> + Send + Sync>;

struct Renewal {
    write: Write,
    before: Value,
    after: Value,
    checks: Vec<Check>,
}

fn text<'a>(object: &'a Value, field: &str) -> Outcome<&'a str> {
    object[field]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(changed)
}

// Compare complete values, including all nested routes, to reject unrelated
// provider/account revisions, changed consent, additional fields or new pins.
fn proposal(route: &Value, generation: Uuid, version: &str) -> Outcome<(Value, Value)> {
    let adapter = &route["adapter"];
    let old = text(adapter, "version")?;
    let previous = release(old).map_err(|_| changed())?;
    let current = release(version).map_err(|_| changed())?;
    if !([0, 2, 0]..current).contains(&previous)
        || *adapter != json!({"id":"gateway","version":old,"digest":null})
    {
        return Err(changed());
    }
    let pins = rows(route, "filters")?;
    if !(1..=3).contains(&pins.len()) {
        return Err(changed());
    }
    let mut filters = Vec::new();
    for pin in pins {
        let stage = text(pin, "stage")?;
        let id = text(pin, "id")?;
        if !matches!(stage, "request" | "privacy" | "event") || !valid_id(id) {
            return Err(changed());
        }
        filters.push(json!({"stage":stage, "id":id}));
    }
    let renew = |member: &mut Value| -> Outcome<()> {
        if member["adapter"] != *adapter
            || member["generation"] != json!(generation)
            || member["filters"] != route["filters"]
            || member["app"] != route["app"]
        {
            return Err(changed());
        }
        member
            .as_object_mut()
            .ok_or_else(changed)?
            .remove("generation");
        member["adapter"]["version"] = json!(version);
        Ok(())
    };
    let mut expected = route.clone();
    renew(&mut expected)?;
    let mut input = json!({"provider_id":route["provider_id"], "enabled":true,"filters":filters});
    if let Some(routing) = expected.get_mut("routing") {
        let mut alternatives = Vec::new();
        let items = routing
            .get_mut("alternatives")
            .and_then(Value::as_array_mut)
            .ok_or_else(changed)?;
        if !(1..=7).contains(&items.len()) {
            return Err(changed());
        }
        for item in items {
            renew(item.get_mut("route").ok_or_else(changed)?)?;
            alternatives
                .push(json!({"provider_id":item["route"]["provider_id"],"weight":item["weight"]}));
        }
        input["alternatives"] = Value::Array(alternatives);
        input["weight"] = routing["weight"].clone();
        input["allow_retry"] = routing["allow_retry"].clone();
        // The linked selector ships together with the gateway. Every
        // independently installed selector must keep its exact file pin.
        if routing["selector"]["id"] == "routing-fixed" {
            if routing["selector"] != json!({"id":"routing-fixed","version":old,"digest":null})
                || routing["allow_retry"] != false
            {
                return Err(changed());
            }
            routing["selector"]["version"] = json!(version);
        }
    }
    Ok((input, expected))
}

async fn prepare(ctx: &Context<'_>, input: Value, revision: u64) -> Outcome<Renewal> {
    let Generation { generation } = decode(input)?;
    if generation.is_nil() {
        return Err(invalid());
    }
    let saved = status(ctx, revision).await?;
    let before = saved["route"].clone();
    if saved["enabled"] != true || saved["ready"] != false || before["app"] != ctx.scope.app {
        return Err(changed());
    }
    let (args, after) = proposal(&before, generation, env!("CARGO_PKG_VERSION"))?;
    let core = &ctx.app.core;
    let target = |id: &str| Invoke::new(id, Value::Null).app(&ctx.scope.app);
    let wire = text(&before, "protocol")?;
    let gateway = target(&format!("gateway.local.{wire}"));
    let mut checks: Vec<Check> = vec![Box::new(
        core.verify_web_distribution(&gateway, "gateway", revision, Effect::Write)
            .await?,
    )];
    for pin in rows(&before, "filters")? {
        let req = target(&format!("gateway.filter.{}", text(pin, "stage")?));
        checks.push(Box::new(
            core.verify_web_binding(&req, text(pin, "id")?, text(pin, "digest")?, revision)
                .await?,
        ));
    }
    if let Some(routing) = before.get("routing") {
        let req = target("routing.select");
        let selector = &routing["selector"];
        let id = text(selector, "id")?;
        if id == "routing-fixed" {
            checks.push(Box::new(
                core.verify_web_distribution(&req, id, revision, Effect::Read)
                    .await?,
            ));
        } else {
            checks.push(Box::new(
                core.verify_web_binding(&req, id, text(selector, "digest")?, revision)
                    .await?,
            ));
        }
    }
    Ok(Renewal {
        write: Write::new(ctx, "proxy", "proxy.configure", args),
        before,
        after,
        checks,
    })
}

fn verify(before: &Value, after: &Value, preview: &Value) -> Outcome<()> {
    if preview["app"] != before["app"]
        || preview["enabled"] != true
        || preview["before"] != *before
        || preview["after"] != *after
    {
        return Err(changed());
    }
    Ok(())
}

pub(super) async fn preview(
    ctx: &Context<'_>,
    input: Value,
    revision: u64,
) -> Outcome<(Value, Value)> {
    let renewal = prepare(ctx, input, revision).await?;
    let plan = renewal.write.preview(ctx, revision).await?;
    verify(&renewal.before, &renewal.after, &plan)?;
    let mut review = fields(&plan, &["app", "before", "after"]);
    review["impact"] = json!(
        "重新核准所列协议实现和原有的正文处理权限。请求与隐私处理器可读取和修改完整请求，事件处理器可读取和修改响应。候选、顺序、权重及重试许可保持原值。旧会话失效，本次不发送上游请求。"
    );
    review["recovery"] =
        json!("如不再信任所列程序，请取消。可撤回正文权限或停用代理，再重新配置。");
    Ok((review, plan))
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, guard: &Guard) -> Outcome<Value> {
    ctx.check()?;
    let renewal = prepare(ctx, input, guard.generation).await?;
    verify(&renewal.before, &renewal.after, &guard.preview)?;
    // The core reproduces the plan under the write gate. Verify every file
    // again while holding that gate, just before the final authority check.
    renewal
        .write
        .apply_checked(ctx, guard, move || {
            renewal.checks.iter().try_for_each(|check| check())
        })
        .await
}
