use super::*;
use std::collections::BTreeMap;

pub fn providers(ctx: &mut Context) -> Result<BTreeMap<String, Vec<Value>>> {
    let directory = ctx.call("provider.list", json!({}))?;
    let values = directory["providers"]
        .as_array()
        .context("无法读取供应商目录")?;
    let mut providers: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for p in values {
        if p["custody"] != "hub"
            || p["assigned"] == true
            || !p["app"]
                .as_str()
                .and_then(agentdrome_native_spec::lookup)
                .and_then(|app| app.route(p["protocol"].as_str()?))
                .is_some_and(|route| route.accepts("hub"))
        {
            continue;
        }
        let account = p["account_id"].as_str().context("供应商缺少账号绑定")?;
        providers.entry(account.into()).or_default().push(json!({
            "id":p["id"],"name":p["name"],"model":p["model"],
            "protocol":p["protocol"],"revision":p["revision"]
        }));
    }
    for rows in providers.values_mut() {
        rows.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    }
    Ok(providers)
}

pub fn read(ctx: &mut Context, db: &Connection, call: &Call) -> Result<Value> {
    let providers = providers(ctx);
    let providers_available = providers.is_ok();
    let mut providers = providers.unwrap_or_default();
    let now = Utc::now().timestamp();
    let mut query = db.prepare("SELECT public FROM accounts ORDER BY rowid")?;
    let mut accounts = Vec::new();
    let (mut expired, mut expiring) = (0, 0);
    for data in query.query_map([], |row| row.get::<_, String>(0))? {
        let a: Account = serde_json::from_str(&data?)?;
        if !a.delegated() || !call.app.is_empty() && call.app != a.app {
            continue;
        }
        let mut nodes = Vec::new();
        for node in &a.nodes {
            let at = a.expiry.get(node);
            let status = if !permitted(&a, node, now) {
                expired += 1;
                "expired"
            } else if at.is_some_and(|until| *until - now <= 7 * 86400) {
                expiring += 1;
                "expiring"
            } else {
                "active"
            };
            nodes.push(json!({"id":node,"status":status,"expires_at":at}));
        }
        accounts.push(
            json!({"account_id":a.id,"name":a.name,"app":a.app,"revision":a.revision,
            "can_grant":providers_available&&a.status=="ready","can_revoke":!nodes.is_empty(),
            "providers":providers.remove(&a.id).unwrap_or_default(),"nodes":nodes}),
        );
    }
    Ok(
        json!({"accounts":accounts,"expired":expired,"expiring":expiring,"at":now,
        "providers_available":providers_available}),
    )
}
