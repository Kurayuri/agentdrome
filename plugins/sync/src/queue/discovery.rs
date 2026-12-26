use super::*;
use std::collections::BTreeSet;

/// Enumerate only persisted work. This operation never invokes a collector,
/// opens a network client, or creates a missing queue.
pub fn destinations(dir: &Path, call: &Call) -> Result<Value> {
    let mut targets = vec![];
    let mut apps = BTreeSet::new();
    let path = dir.join("delivery.db");
    if let Some(db) = reader(&path)? {
        let mut stmt=db.prepare("SELECT DISTINCT app FROM lanes WHERE node=?1 UNION SELECT DISTINCT app FROM outbox WHERE node=?1")?;
        for product in stmt.query_map([&call.node], |r| r.get::<_, String>(0))? {
            apps.insert(product?);
        }
        if let Some(hub) = destination(call)
            && has_binding(&db)?
        {
            let mut stmt=db.prepare("SELECT DISTINCT app,lane FROM outbox WHERE node=?1 AND hub_id=?2 ORDER BY app,lane")?;
            for row in stmt.query_map((&call.node, hub), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (app, lane) = row?;
                targets.push(json!({"kind":"outbox","app":app,"lane":lane}));
            }
        }
        let mut stmt=db.prepare("SELECT app,lane FROM lanes WHERE node=?1 AND staged IS NOT NULL AND (last_error IS NULL OR last_error NOT LIKE '%conflict') ORDER BY app,lane")?;
        for row in stmt.query_map([&call.node], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (app, lane) = row?;
            targets.push(json!({"kind":"staged","app":app,"lane":lane}));
        }
    }
    let path = dir.join("gateway.db");
    if (call.role == Role::Hub || call.node == call.local_node)
        && let Some(db) = reader(&path)?
    {
        let mut stmt =
            db.prepare("SELECT app,min(conflicts)<?1 FROM inbox WHERE (?2 IS NULL OR node=?2) GROUP BY app ORDER BY app")?;
        for row in stmt.query_map(
            (crate::gateway::CONFIRMED, crate::gateway::sender(call)),
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
        )? {
            let (product, retry) = row?;
            if retry {
                let kind = if call.role == Role::Hub {
                    "gateway"
                } else {
                    "local_gateway"
                };
                targets.push(json!({"kind":kind,"app":product,"lane":"usage"}));
            }
            apps.insert(product);
        }
    }
    Ok(json!({"targets":targets,"apps":apps}))
}
