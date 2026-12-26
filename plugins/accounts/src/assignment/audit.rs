use super::*;
use rusqlite::Transaction;

pub(crate) fn record(
    tx: &Transaction,
    call: &Call,
    before: Option<&Account>,
    after: Option<&Account>,
) -> Result<()> {
    let account = after.or(before).context("missing account")?;
    if account.custody != "hub" {
        return Ok(());
    }
    let at = Utc::now().timestamp();
    let nodes: BTreeSet<_> = before
        .into_iter()
        .chain(after)
        .flat_map(|a| &a.nodes)
        .collect();
    for node in nodes {
        let state = |a: &Account| a.nodes.contains(node).then(|| a.expiry.get(node).copied());
        let previous = before.and_then(state);
        let next = after.and_then(state);
        let event = match (previous, next) {
            (None, Some(_)) => "grant",
            (Some(_), None) => "revoke",
            (Some(a), Some(b)) if a != b => "renew",
            _ => continue,
        };
        tx.execute("INSERT INTO assignments(at,actor,account_id,revision,node,event,previous_expiry,expires_at)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![at,call.node,account.id,account.revision,node,event,previous.flatten(),next.flatten()])?;
    }
    Ok(())
}

pub fn read(db: &Connection, call: &Call) -> Result<Value> {
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='assignments')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(json!({"entries":[],"has_more":false}));
    }
    let limit = call.input["limit"].as_u64().unwrap_or(50).clamp(1, 200) as usize;
    let mut query = db.prepare(
        "SELECT id,at,actor,account_id,revision,node,event,previous_expiry,expires_at
        FROM assignments WHERE (?1 IS NULL OR account_id=?1) AND (?2 IS NULL OR node=?2)
        AND (?3 IS NULL OR id<?3) ORDER BY id DESC LIMIT ?4",
    )?;
    let mut rows = query.query(params![
        call.input["account_id"].as_str(),
        call.input["node"].as_str(),
        call.input["before"].as_i64(),
        limit + 1
    ])?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next()? {
        entries.push(json!({"id":row.get::<_,u64>(0)?,"at":row.get::<_,i64>(1)?,
            "actor":row.get::<_,String>(2)?,"account_id":row.get::<_,String>(3)?,
            "revision":row.get::<_,u64>(4)?,"node":row.get::<_,String>(5)?,
            "event":row.get::<_,String>(6)?,"previous_expiry":row.get::<_,Option<i64>>(7)?,
            "expires_at":row.get::<_,Option<i64>>(8)?}));
    }
    let more = entries.len() > limit;
    entries.truncate(limit);
    Ok(json!({"entries":entries,"has_more":more}))
}
