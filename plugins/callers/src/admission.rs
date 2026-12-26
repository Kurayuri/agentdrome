//! A reservation is the authorization boundary. Recheck the lease and exact
//! candidate inside the same immediate transaction that consumes one attempt.
use crate::{
    policy::{self, MAX_REVISION, Stored},
    store::{active, midnight},
};
use agentdrome_metrics::observed::model;
use agentdrome_plugin_sdk::valid_id;
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    caller: String,
    revision: Option<u64>,
}

fn authorized(entry: Option<Stored>, revision: Option<u64>) -> Result<Stored, &'static str> {
    match entry {
        None => Err("missing"),
        Some(v) if !v.enabled => Err("revoked"),
        Some(v) if revision.is_some_and(|r| v.policy.revision != r) => Err("stale"),
        Some(v) => Ok(v),
    }
}

pub fn check(db: &Connection, app: &str, req: Check) -> Result<Value> {
    let entry = policy::get(db, app, &req.caller)?;
    let p = match authorized(entry, req.revision) {
        Ok(entry) => entry.policy,
        Err(reason) => return Ok(json!({"allowed":false,"reason":reason})),
    };
    Ok(
        json!({"allowed":true,"app":app,"caller":p.caller,"revision":p.revision,
              "providers":p.providers,"models":p.models}),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    caller: String,
    revision: u64,
    provider_id: String,
    provider_revision: u64,
    model: String,
    policy: String,
    attempt: Uuid,
    boot: Uuid,
}

impl Attempt {
    fn validate(&self) -> Result<()> {
        ensure!(
            !self.attempt.is_nil()
                && !self.boot.is_nil()
                && valid_id(&self.caller)
                && valid_id(&self.provider_id)
                && (1..=MAX_REVISION).contains(&self.revision)
                && (1..=MAX_REVISION).contains(&self.provider_revision)
                && model(&self.model).is_some()
                && matches!(
                    self.policy.as_str(),
                    "fixed" | "ordered" | "weighted" | "other"
                ),
            "路由尝试参数错误"
        );
        Ok(())
    }

    fn decide(&self, db: &Connection, app: &str, day: i64) -> Result<&'static str> {
        let entry = policy::get(db, app, &self.caller)?;
        let e = match authorized(entry, Some(self.revision)) {
            Ok(entry) => entry,
            Err(reason) => return Ok(reason),
        };
        let p = &e.policy;
        if !p
            .providers
            .iter()
            .any(|pin| pin.id == self.provider_id && pin.revision == self.provider_revision)
        {
            return Ok("provider");
        }
        if !p.models.contains(&self.model) {
            return Ok("model");
        }
        if day < e.day {
            return Ok("clock");
        }
        let used = e.used_on(day);
        if used >= p.daily_budget {
            return Ok("budget");
        }
        if active(db, app, &self.caller)? >= p.concurrency {
            return Ok("concurrency");
        }
        ensure!(
            db.execute(
                "UPDATE callers SET used=?1,day=?2 WHERE app=?3 AND caller=?4",
                params![used + 1, day, app, self.caller]
            )? == 1,
            "预留次数失败"
        );
        Ok("reserved")
    }
}

// A home has a single host. The same boot ID covers every application. A
// late callback from a former boot can never release the new host's slots.
fn current_boot(db: &Connection, boot: &[u8]) -> Result<bool> {
    let retired: Option<bool> = db
        .query_row("SELECT retired FROM boots WHERE id=?1", [boot], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(retired) = retired {
        return Ok(!retired);
    }
    db.execute(
        "UPDATE claims SET outcome='unknown' WHERE outcome='pending'",
        [],
    )?;
    db.execute("UPDATE boots SET retired=1 WHERE retired=0", [])?;
    db.execute("INSERT INTO boots(id) VALUES(?1)", [boot])?;
    Ok(true)
}

pub fn reserve(db: &Connection, app: &str, req: Attempt, at: i64) -> Result<Value> {
    req.validate()?;
    let key = req.attempt.as_bytes().as_slice();
    let boot = req.boot.as_bytes().as_slice();
    let reply =
        |reason: &str| json!({"allowed":reason=="reserved","attempt":req.attempt,"reason":reason});
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM claims WHERE attempt=?1)",
        [key],
        |r| r.get(0),
    )? {
        // A lost successful reply is never a license to send again.
        return Ok(reply("duplicate"));
    }
    let reason = if current_boot(db, boot)? {
        req.decide(db, app, midnight(at))?
    } else {
        "stale"
    };
    let outcome = if reason == "reserved" {
        "pending"
    } else {
        "denied"
    };
    db.execute(
        "INSERT INTO claims (attempt,app,boot,outcome) VALUES(?1,?2,?3,?4)",
        params![key, app, boot, outcome],
    )?;
    db.execute("INSERT INTO audit(attempt,at,app,caller,revision,provider_id,provider_revision,model,policy,reason)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![key,at,app,req.caller,req.revision,req.provider_id,req.provider_revision,req.model,req.policy,reason])?;
    // Keep bounded route metadata. The smaller claims retain just enough
    // information for replay rejection and idempotent completion.
    db.execute(
        "DELETE FROM audit WHERE seq IN (
        SELECT a.seq FROM audit a JOIN claims c USING(attempt)
        WHERE a.app=?1 AND a.caller=?2 AND c.outcome<>'pending'
        ORDER BY a.seq DESC LIMIT -1 OFFSET 256)",
        [app, &req.caller],
    )?;
    Ok(reply(reason))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finish {
    attempt: Uuid,
    boot: Uuid,
    outcome: String,
}

pub fn finish(db: &Connection, app: &str, req: Finish) -> Result<Value> {
    ensure!(
        !req.attempt.is_nil()
            && !req.boot.is_nil()
            && matches!(
                req.outcome.as_str(),
                "success" | "rejected" | "failed" | "unknown" | "cancelled"
            ),
        "路由结果错误"
    );
    // Revisions may have changed in flight. Only the original host and
    // application may close this attempt; a final outcome is immutable.
    let key = req.attempt.as_bytes().as_slice();
    let boot = req.boot.as_bytes().as_slice();
    let prior: Option<String> = db
        .query_row(
            "SELECT outcome FROM claims WHERE attempt=?1 AND app=?2 AND boot=?3",
            params![key, app, boot],
            |r| r.get(0),
        )
        .optional()?;
    let finished = if prior.as_deref() == Some("pending") {
        db.execute(
            "UPDATE claims SET outcome=?1 WHERE attempt=?2 AND outcome='pending'",
            params![req.outcome, key],
        )? == 1
    } else {
        prior.as_ref() == Some(&req.outcome)
    };
    Ok(json!({"finished":finished,"attempt":req.attempt}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Audit {
    caller: String,
    limit: Option<usize>,
}

pub fn audit(db: &Connection, app: &str, req: Audit) -> Result<Value> {
    let limit = req.limit.unwrap_or(25);
    ensure!(
        valid_id(&req.caller) && (1..=100).contains(&limit),
        "调用方或记录条数错误"
    );
    let mut statement = db.prepare(
        "SELECT a.attempt,a.at,a.revision,a.provider_id,a.provider_revision,a.model,a.policy,a.reason,c.outcome
         FROM audit a JOIN claims c USING(attempt)
         WHERE a.app=?1 AND a.caller=?2 ORDER BY a.seq DESC LIMIT ?3")?;
    let mut rows = statement.query(params![app, req.caller, limit])?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next()? {
        entries.push(
            json!({"attempt":Uuid::from_slice(&row.get::<_,Vec<u8>>(0)?)?,
            "at":row.get::<_,i64>(1)?,"revision":row.get::<_,u64>(2)?,
            "provider_id":row.get::<_,String>(3)?,"provider_revision":row.get::<_,u64>(4)?,
            "model":row.get::<_,String>(5)?,"policy":row.get::<_,String>(6)?,
            "reason":row.get::<_,String>(7)?,"outcome":row.get::<_,String>(8)?}),
        );
    }
    Ok(json!({"app":app,"caller":req.caller,"entries":entries}))
}
