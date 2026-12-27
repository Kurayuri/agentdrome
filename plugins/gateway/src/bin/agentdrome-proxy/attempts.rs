//! Each accepted dispatch first records a pending attempt in the same
//! IMMEDIATE transaction as the circuit check. Lost replies cannot turn an
//! uncertain send into a retry. Never use the paged history view for admission.
mod archive;

use super::{
    Route,
    dispatch::{Dispatch, Selection},
    filters,
};
use agentdrome_plugin_sdk::Call;
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) const BREAKER_FAILURES: u32 = 3;
const COOLDOWN: i64 = 60;

pub(super) fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS attempts(
            seq INTEGER PRIMARY KEY,
            app TEXT NOT NULL,
            generation TEXT NOT NULL,
            boot TEXT NOT NULL,
            attempt TEXT NOT NULL UNIQUE,
            request_id TEXT NOT NULL,
            attempt_number INTEGER NOT NULL CHECK(attempt_number BETWEEN 1 AND 8),
            authorized INTEGER NOT NULL,
            session_hash TEXT NOT NULL,
            provider_id TEXT NOT NULL,
            provider_revision INTEGER NOT NULL,
            account_revision INTEGER NOT NULL,
            policy TEXT NOT NULL,
            reason TEXT NOT NULL,
            outcome TEXT NOT NULL DEFAULT 'pending',
            filters TEXT NOT NULL DEFAULT '[]',
            filter_failure TEXT,
            at INTEGER NOT NULL,
            finished_at INTEGER,
            UNIQUE(request_id,attempt_number),
            UNIQUE(request_id,provider_id)
        );
        CREATE INDEX IF NOT EXISTS attempts_app ON attempts(app,seq DESC);
        CREATE INDEX IF NOT EXISTS pending_provider ON attempts(
            app,provider_id,provider_revision,account_revision,boot
        ) WHERE outcome='pending';
        CREATE TABLE IF NOT EXISTS route_health(
            app TEXT NOT NULL,
            provider_id TEXT NOT NULL,
            provider_revision INTEGER NOT NULL,
            account_revision INTEGER NOT NULL,
            failures INTEGER NOT NULL,
            last_failure_at INTEGER,
            PRIMARY KEY(app,provider_id,provider_revision,account_revision)
        )",
    )?;
    if !with_filters(db)? {
        db.execute_batch(
            "ALTER TABLE attempts ADD COLUMN filters TEXT NOT NULL DEFAULT '[]';
            ALTER TABLE attempts ADD COLUMN filter_failure TEXT;",
        )?;
    }
    archive::initialize(db)
}

fn with_filters(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('attempts') WHERE name='filters')",
        [],
        |r| r.get(0),
    )?)
}

// G03 routes remain readable before the first G04 attempt. Never create
// directories, run migrations or update a circuit in a read-only operation.
fn available(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='attempts')",
        [],
        |r| r.get(0),
    )?)
}

#[derive(Default)]
pub(super) struct Health {
    pub failures: u32,
    pub last_failure_at: Option<i64>,
    pub blocked_until: Option<i64>,
    pub probe_busy: bool,
    succeeded: bool,
}

impl Health {
    pub fn level(&self) -> &'static str {
        if self.blocked_until.is_some() || self.probe_busy {
            "unhealthy"
        } else if self.succeeded {
            "healthy"
        } else {
            "unknown"
        }
    }
}

pub(super) fn health(
    db: &Connection,
    route: &Route,
    boot: Option<Uuid>,
    now: i64,
) -> Result<Health> {
    if !available(db)? {
        return Ok(Health::default());
    }
    let row: Option<(u32, Option<i64>)> = db
        .query_row(
            "SELECT failures,last_failure_at FROM route_health
         WHERE app=? AND provider_id=? AND provider_revision=? AND account_revision=?",
            params![
                route.app,
                route.provider_id,
                route.provider_revision,
                route.account_revision
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((failures, last_failure_at)) = row else {
        return Ok(Health::default());
    };
    let mut health = Health {
        failures,
        last_failure_at,
        succeeded: failures == 0,
        ..Health::default()
    };
    if failures >= BREAKER_FAILURES {
        let until = last_failure_at
            .context("缺少熔断时间")?
            .saturating_add(COOLDOWN);
        if now < until {
            health.blocked_until = Some(until);
        } else if let Some(boot) = boot {
            // Only this host incarnation can have a probe still in flight.
            // An interrupted, older request still remains non-retryable.
            health.probe_busy = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM attempts
                 WHERE app=? AND provider_id=? AND provider_revision=? AND account_revision=?
                   AND boot=? AND outcome='pending')",
                params![
                    route.app,
                    route.provider_id,
                    route.provider_revision,
                    route.account_revision,
                    boot.to_string()
                ],
                |row| row.get(0),
            )?;
        }
    }
    Ok(health)
}

pub(super) struct Previous {
    pub id: String,
    pub revision: u64,
    pub state: String,
    pub policy: String,
}

// This is a hint for a new request, never admission or replay evidence.
// Only consult successful records still inside the bounded history. Order
// by dispatch so a late reply cannot displace a newer successful request.
pub(super) fn preferred(
    db: &Connection,
    app: &str,
    request: &Dispatch,
    mask: u8,
) -> Result<Option<(String, u64, u64)>> {
    Ok(db
        .query_row(
            "SELECT provider_id,provider_revision,account_revision FROM attempts
         WHERE app=? AND generation=? AND boot=? AND session_hash=? AND authorized=?
           AND request_id<>? AND policy='weighted' AND outcome='success'
         ORDER BY seq DESC LIMIT 1",
            params![
                app,
                request.generation.to_string(),
                request.boot.to_string(),
                request.session_hash,
                mask,
                request.request_id.to_string()
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?)
}

// The mask indexes an immutable generation in configuration order. A
// subsequent attempt must have exactly the same authorized intersection.
pub(super) fn previous(
    db: &Connection,
    app: &str,
    request: &Dispatch,
    mask: u8,
    now: i64,
) -> Result<Option<Vec<Previous>>> {
    let used: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM attempts WHERE attempt=?)",
        [request.attempt.to_string()],
        |row| row.get(0),
    )?;
    if used || archive::replay(db, request.attempt, request.request_id)? {
        return Ok(None);
    }
    let mut q = db.prepare(
        "SELECT provider_id,provider_revision,outcome,policy,
            app=? AND boot=? AND generation=? AND authorized=? AND session_hash=?
         FROM attempts WHERE request_id=? ORDER BY attempt_number",
    )?;
    let mut rows = q.query(params![
        app,
        request.boot.to_string(),
        request.generation.to_string(),
        mask,
        request.session_hash,
        request.request_id.to_string()
    ])?;
    let mut attempts = vec![];
    while let Some(row) = rows.next()? {
        if !row.get::<_, bool>(4)? {
            return Ok(None);
        }
        attempts.push(Previous {
            id: row.get(0)?,
            revision: row.get(1)?,
            state: row.get(2)?,
            policy: row.get(3)?,
        });
    }
    drop(rows);
    if !archive::current(db, request.boot, now)? {
        return Ok(None);
    }
    Ok(Some(attempts))
}

pub(super) fn record(
    db: &Connection,
    request: &Dispatch,
    mask: u8,
    number: usize,
    selection: &Selection<'_>,
    now: i64,
) -> Result<()> {
    let route = selection.route;
    db.execute(
        "INSERT INTO attempts(
            app,generation,boot,attempt,request_id,attempt_number,authorized,session_hash,
            provider_id,provider_revision,account_revision,policy,reason,at,filters)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            route.app,
            request.generation.to_string(),
            request.boot.to_string(),
            request.attempt.to_string(),
            request.request_id.to_string(),
            number,
            mask,
            request.session_hash,
            route.provider_id,
            route.provider_revision,
            route.account_revision,
            selection.policy,
            selection.reason,
            now,
            serde_json::to_string(&route.filters)?
        ],
    )?;
    Ok(())
}

pub(super) fn finish(db: &Connection, call: &Call, now: i64) -> Result<Value> {
    initialize(db)?;
    let boot = super::string(&call.input, "boot")?;
    let attempt = super::string(&call.input, "attempt")?;
    let outcome = super::string(&call.input, "outcome")?;
    let stage = match call.input.get("filter_failure") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_str().context("处理阶段无效")?),
    };
    let failure = match outcome.as_str() {
        "unsubmitted" | "rejected" | "failed" | "unknown" => Some(true),
        "success" => Some(false),
        "denied" | "cancelled" => None,
        _ => anyhow::bail!("无效的路由结果"),
    };
    // A failed processor is a local denial. It never authorizes retry,
    // regardless of the upstream result or whether a stream has started.
    let (outcome, failure) = if stage.is_some() {
        ("denied", None)
    } else {
        (outcome.as_str(), failure)
    };
    let reply = json!({"finished":true,"attempt":attempt});
    let Some((provider, revision, account_revision, state, pins, prior_stage)) = db
        .query_row(
            "SELECT provider_id,provider_revision,account_revision,outcome,filters,filter_failure
             FROM attempts WHERE app=? AND boot=? AND attempt=?",
            params![call.app, boot, attempt],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u64>(1)?,
                    row.get::<_, u64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?
    else {
        ensure!(
            archive::receipt(db, &call.app, &boot, &attempt, outcome, stage)?,
            "找不到本次路由"
        );
        return Ok(reply);
    };
    filters::evidence(&pins, stage)?;
    if state == outcome && prior_stage.as_deref() == stage {
        return Ok(reply);
    }
    ensure!(state == "pending", "已记录其他路由结果");
    db.execute(
        "UPDATE attempts SET outcome=?,finished_at=?,filter_failure=? WHERE attempt=?",
        params![outcome, now, stage, attempt],
    )?;
    if let Some(failure) = failure {
        db.execute(
            "INSERT INTO route_health
            (app,provider_id,provider_revision,account_revision,failures,last_failure_at)
            VALUES(?,?,?,?,?,?) ON CONFLICT DO UPDATE SET
              failures=CASE WHEN excluded.failures=0 THEN 0 ELSE min(failures+1,4294967295) END,
              last_failure_at=COALESCE(excluded.last_failure_at,last_failure_at)",
            params![
                call.app,
                provider,
                revision,
                account_revision,
                failure,
                failure.then_some(now)
            ],
        )?;
    }
    archive::prune(db, &call.app)?;
    Ok(reply)
}

pub(super) fn history(db: &Connection, call: &Call) -> Result<Value> {
    let offset = call.input["offset"].as_u64().unwrap_or(0);
    let limit = call.input["limit"].as_u64().unwrap_or(25);
    ensure!(
        (1..=100).contains(&limit) && offset <= u32::MAX as u64,
        "无效的历史分页"
    );
    let mut items = vec![];
    if available(db)? {
        // A read against the G04 database must not mutate its schema.
        let fields = if with_filters(db)? {
            "filters,filter_failure"
        } else {
            "'[]',NULL"
        };
        let mut q = db.prepare(&format!(
            "SELECT at,attempt,request_id,attempt_number,provider_id,provider_revision,
                    policy,reason,outcome,finished_at,{fields}
             FROM attempts WHERE app=? ORDER BY seq DESC LIMIT ? OFFSET ?"
        ))?;
        let mut rows = q.query(params![call.app, limit + 1, offset])?;
        while let Some(r) = rows.next()? {
            let stage = r.get::<_, Option<String>>(11)?;
            let pins = filters::evidence(&r.get::<_, String>(10)?, stage.as_deref())?;
            items.push(json!({
                "at":r.get::<_,i64>(0)?,"attempt":r.get::<_,String>(1)?,
                "request_id":r.get::<_,String>(2)?,"attempt_number":r.get::<_,u8>(3)?,
                "provider_id":r.get::<_,String>(4)?,"provider_revision":r.get::<_,u64>(5)?,
                "policy":r.get::<_,String>(6)?,"reason":r.get::<_,String>(7)?,
                "outcome":r.get::<_,String>(8)?,"finished_at":r.get::<_,Option<i64>>(9)?,
                "filters":pins,"filter_failure":stage
            }));
        }
    }
    let more = items.len() > limit as usize;
    items.truncate(limit as usize);
    Ok(json!({"items":items,"has_more":more,"next_offset":more.then_some(offset+limit)}))
}
