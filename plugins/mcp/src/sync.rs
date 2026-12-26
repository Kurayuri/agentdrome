//! Single-item plans. A plan pins the chosen catalog revision, native target,
//! external file baseline, prior ownership, and executable evidence. A verified
//! write to another managed entry keeps the baseline for project composition.
use crate::{
    catalog::{self, Database, Install, Pending, Pin, Program, Server, Slot, Target, Tracker},
    files::{self, Location, Snapshot, digest},
    native::Document,
};
use agentdrome_plugin_sdk::{Call, Phase};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const STALE: &str = "MCP 预演已失效，请重新核对目标、目录版本及本机配置";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Id {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Undo {
    id: String,
    receipt: String,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Action {
    Enable,
    Disable,
    Remove,
    Detach,
    Rollback,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    revision: u64,
    action: Action,
    expect: Option<String>,
}

struct Evidence {
    program: Option<Program>,
    reason: &'static str,
}

impl Evidence {
    fn check(target: Target, server: &Server) -> Self {
        if !server.supported(target) {
            return Self {
                program: None,
                reason: "unsupported_reference",
            };
        }
        if let Some(cmd) = &server.command {
            return match files::program(cmd) {
                Ok(program) => Self {
                    program: Some(program),
                    reason: "",
                },
                Err(_) => Self {
                    program: None,
                    reason: "program_unavailable",
                },
            };
        }
        Self {
            program: None,
            reason: "",
        }
    }
}

fn check(db: &Database, target: Target, pin: Pin) -> Result<Value> {
    let server = db.pinned(&pin.id, pin.revision)?;
    let evidence = Evidence::check(target, server);
    let proof = if !evidence.reason.is_empty() {
        "unavailable"
    } else if evidence.program.is_some() {
        "local_executable"
    } else {
        "url_format"
    };
    Ok(json!({"id":pin.id,"revision":pin.revision,"app":target,
        "supported":server.supported(target),"reason":evidence.reason,"evidence":proof,
        "available":if evidence.reason.is_empty() {server.command.as_ref().map(|_|true)} else {Some(false)},
        "program_sha256":evidence.program.as_ref().map(|p|&p.sha256),
        "references":if server.references() {"client_environment_unverified"} else {"none"},
        "connection":"unverified"}))
}

impl Tracker {
    // A crash can leave an intent on either side of atomic replacement.
    // Resolve it by exact content, never by adopting an unrelated native row.
    pub fn observe(&mut self, file: &Snapshot) -> &'static str {
        let location = file.key();
        if !self.root.is_empty()
            && self.root != location
            && (self.pending.is_some()
                || self
                    .slots
                    .values()
                    .any(|s| s.now.is_some() || s.receipt.is_some()))
        {
            return "home_changed";
        }
        let fingerprint = file.fingerprint();
        if let Some(pending) = self.pending.as_ref() {
            let actual = digest(&file.text);
            if actual == pending.after {
                self.slots.insert(pending.id.clone(), pending.next.clone());
                self.baseline.clone_from(&pending.baseline);
                self.last.clone_from(&fingerprint);
            } else if actual != pending.before {
                return "pending_sync";
            }
            self.pending = None;
        }
        self.root = location;
        if self.last != fingerprint {
            self.baseline = digest(("external", &fingerprint));
            self.last = fingerprint;
        }
        ""
    }
}

struct View<'a> {
    target: Target,
    file: Option<&'a Snapshot>,
    doc: Option<Document<'a>>,
    tracker: Tracker,
    reason: &'static str,
}

impl<'a> View<'a> {
    fn inspect(db: &Database, target: Target, file: Option<&'a Snapshot>) -> Self {
        let mut tracker = db.tracker(target);
        let mut reason = "unsafe_file";
        let mut doc = None;
        if let Some(file) = file {
            reason = tracker.observe(file);
            if reason.is_empty() {
                doc = Document::parse(target, file.text.as_deref().unwrap_or("")).ok();
                if doc.is_none() {
                    reason = "invalid_config";
                }
            }
        }
        Self {
            target,
            file,
            doc,
            tracker,
            reason,
        }
    }

    fn status(&self, id: &str) -> &'static str {
        match &self.doc {
            None => self.reason,
            Some(doc) => doc.status(id, self.tracker.slots.get(id).and_then(|s| s.now.as_ref())),
        }
    }

    fn row(&self, server: &Server) -> Value {
        let slot = self.tracker.slots.get(&server.id);
        let now = slot.and_then(|s| s.now.as_ref());
        let mut entry = json!(server);
        let mut portable = entry.clone();
        portable.as_object_mut().unwrap().remove("revision");
        entry["digest"] = json!(digest(portable));
        entry["status"] = json!(self.status(&server.id));
        entry["managed"] = json!(now.is_some());
        entry["detachable"] = json!(
            now.is_some()
                || slot.is_some_and(|s| s.receipt.is_some())
                || self.tracker.busy(&server.id)
        );
        entry["managed_revision"] = json!(now.map(|i| i.server.revision));
        entry["enabled"] = json!(now.map(|i| i.enabled));
        entry["receipt"] = json!(slot.and_then(|s| s.receipt.as_ref()));
        entry["supported"] = json!(server.supported(self.target));
        entry
    }
}

pub fn invoke(db: &mut Database, call: &Call, target: Target, location: Location) -> Result<Value> {
    if call.capability == "mcp.check" {
        return check(db, target, catalog::parse(call)?);
    }
    let file = location.read().ok();
    let view = View::inspect(db, target, file.as_ref());
    match call.capability.as_str() {
        "mcp.list" => {
            let _: Empty = catalog::parse(call)?;
            let servers: Vec<_> = db.servers().map(|s| view.row(s)).collect();
            Ok(
                json!({"app":target,"scope":"default_client","servers":servers,"reason":view.reason}),
            )
        }
        "mcp.status" => {
            let Id { id } = catalog::parse(call)?;
            let mut result = view.row(db.server(&id)?);
            result["app"] = json!(target);
            result["scope"] = json!("default_client");
            Ok(result)
        }
        "mcp.plan" | "mcp.sync" | "mcp.rollback" => change(db, call, view),
        _ => anyhow::bail!("不支持的 MCP 操作"),
    }
}

fn requested(call: &Call, db: &Database) -> Result<(Request, Option<String>)> {
    let (req, receipt) = if call.capability == "mcp.rollback" {
        let Undo { id, receipt } = catalog::parse(call)?;
        ensure!(catalog::is_hash(&receipt), "回滚收据格式无效");
        let revision = db.server(&id)?.revision;
        (
            Request {
                id,
                revision,
                action: Action::Rollback,
                expect: None,
            },
            Some(receipt),
        )
    } else {
        let req: Request = catalog::parse(call)?;
        ensure!(
            req.action != Action::Rollback
                && req
                    .expect
                    .as_deref()
                    .is_none_or(|v| call.capability == "mcp.sync" && catalog::is_hash(v)),
            "请核对 MCP 操作和预演标识"
        );
        (req, None)
    };
    ensure!(
        catalog::valid_id(&req.id) && (1..(1 << 53)).contains(&req.revision),
        "请核对 MCP 服务器 ID 和版本"
    );
    Ok((req, receipt))
}

fn desired(
    server: &Server,
    target: Target,
    slot: &Slot,
    action: Action,
) -> Result<Option<Install>, &'static str> {
    match action {
        Action::Enable => {
            let proof = Evidence::check(target, server);
            if !proof.reason.is_empty() {
                return Err(proof.reason);
            }
            Ok(Some(Install {
                server: server.clone(),
                enabled: true,
                program: proof.program,
            }))
        }
        Action::Disable => Ok(slot.now.clone().map(|mut entry| {
            entry.enabled = false;
            entry
        })),
        Action::Remove => Ok(None),
        Action::Detach => Err("invalid_action"),
        Action::Rollback => {
            if let Some(previous) = &slot.previous
                && previous.enabled
            {
                let proof = Evidence::check(target, &previous.server);
                if !proof.reason.is_empty() {
                    return Err(proof.reason);
                }
                if proof.program != previous.program {
                    return Err("program_changed");
                }
            }
            Ok(slot.previous.clone())
        }
    }
}

fn change(db: &mut Database, call: &Call, view: View<'_>) -> Result<Value> {
    let (req, undo) = requested(call, db)?;
    if req.action == Action::Detach {
        return detach(db, call, view, req);
    }
    let id = &req.id;
    let server = db.server(id).ok();
    let slot = view.tracker.slots.get(id).cloned().unwrap_or_default();
    let status = view.status(id);
    let plan = (|| {
        let server = server.ok_or("missing_server")?;
        if server.revision != req.revision {
            return Err("stale_revision");
        }
        if undo.is_some() && slot.receipt != undo {
            return Err("stale_receipt");
        }
        if !matches!(status, "matched" | "absent") {
            return Err(status);
        }
        let after = desired(server, view.target, &slot, req.action)?;
        let text = view
            .doc
            .as_ref()
            .ok_or("invalid_config")?
            .patch(id, slot.now.as_ref(), after.as_ref())
            .map_err(|_| "invalid_config")?;
        if text.len() > files::LIMIT {
            return Err("config_too_large");
        }
        Ok((after, text))
    })();
    let reason = plan.as_ref().err().copied().unwrap_or("");
    let safe = reason.is_empty();
    let (after, text) = plan.unwrap_or_else(|_| (slot.now.clone(), String::new()));
    let changed = safe && after != slot.now;
    let expect = digest((
        "mcp.sync.v1",
        &call.local_node,
        view.target,
        &view.tracker.root,
        &view.tracker.baseline,
        id,
        req.revision,
        req.action,
        server,
        &slot,
        &after,
        reason,
    ));
    if let Some(supplied) = &req.expect {
        ensure!(supplied == &expect, STALE);
    }
    let receipt = undo
        .clone()
        .or_else(|| changed.then(|| digest(("mcp.receipt.v1", &expect))));
    let mut report = json!({"app":view.target,"scope":"default_client","id":id,"revision":req.revision,
        "action":req.action,"safe":safe,"reason":reason,"status":status,"changed":changed,
        "verified":false,"connection":"unverified","expect":expect,"receipt":receipt,
        "before":slot.now.as_ref().map(Install::public),"after":after.as_ref().map(Install::public)});
    if call.phase != Phase::Apply {
        return Ok(report);
    }
    // Top-level calls carry a core preview. Authorized project callbacks
    // instead bind the exact plan (forward) or last receipt (undo).
    ensure!(
        call.preview
            .as_ref()
            .map_or(req.expect.is_some() || undo.is_some(), |p| p == &report),
        STALE
    );
    ensure!(safe, "MCP 配置存在冲突，请重新预演并核对原因");
    if changed {
        let next = Slot {
            now: after,
            previous: if undo.is_none() { slot.now } else { None },
            receipt: if undo.is_none() { receipt } else { None },
            generation: digest(("generation", expect)),
        };
        publish(db, view, id, next, &text)?;
    } else if db.tracker(view.target).pending.is_some() {
        db.persist(view.target, view.tracker)?;
    }
    report["verified"] = json!(true);
    Ok(report)
}

// Releasing ownership is deliberately independent from parsing or writing a
// native entry. It is the escape hatch after manual edits or a moved home.
fn detach(db: &mut Database, call: &Call, view: View<'_>, req: Request) -> Result<Value> {
    let id = &req.id;
    let slot = view.tracker.slots.get(id);
    let status = view.status(id);
    let reason = match db.server(id) {
        Err(_) => "missing_server",
        Ok(s) if s.revision != req.revision => "stale_revision",
        Ok(_)
            if view.tracker.busy(id)
                || slot.is_some_and(|s| s.now.is_some() || s.receipt.is_some()) =>
        {
            ""
        }
        Ok(_) => "not_managed",
    };
    let safe = reason.is_empty();
    let expect = digest((
        "mcp.detach.v1",
        &call.local_node,
        view.target,
        id,
        req.revision,
        &view.tracker.root,
        &view.tracker.pending,
        slot,
        view.file.map(Snapshot::fingerprint),
        status,
        reason,
    ));
    if let Some(supplied) = &req.expect {
        ensure!(supplied == &expect, STALE);
    }
    let mut report = json!({"app":view.target,"scope":"ownership_only","id":id,"revision":req.revision,
        "action":"detach","status":status,"changed":safe,"safe":safe,"reason":reason,
        "native_unchanged":true,"verified":false,"expect":expect,"receipt":null,
        "before":slot.and_then(|s|s.now.as_ref()).map(Install::public),"after":null,
        "warning":"解除托管会丢弃该项回滚收据，不会删除或停用原生配置。客户端仍可能执行原程序或连接原服务。"});
    if call.phase == Phase::Apply {
        ensure!(safe && call.preview.as_ref() == Some(&report), STALE);
        let mut tracker = view.tracker;
        if tracker.busy(id) {
            tracker.pending = None;
        }
        tracker.slots.insert(
            id.to_owned(),
            Slot {
                generation: digest(("detached", expect)),
                ..Default::default()
            },
        );
        db.persist(view.target, tracker)?;
        report["verified"] = json!(true);
    }
    Ok(report)
}

fn publish(db: &mut Database, view: View<'_>, id: &str, next: Slot, text: &str) -> Result<()> {
    let target = view.target;
    let file = view.file.context(STALE)?;
    let mut tracker = view.tracker;
    if let Some(entry) = &next.now
        && entry.enabled
        && let Some(command) = &entry.server.command
    {
        ensure!(
            Some(files::program(command).context(STALE)?) == entry.program,
            STALE
        );
    }
    // Updating a binary's digest may leave the native command unchanged.
    if file.text.as_deref() == Some(text) {
        file.verify()?;
        tracker.slots.insert(id.to_owned(), next);
    } else {
        tracker.pending = Some(Pending {
            id: id.to_owned(),
            next,
            before: digest(&file.text),
            after: digest(Some(text)),
            baseline: tracker.baseline.clone(),
        });
        db.persist(target, tracker.clone())?;
        let written = file
            .replace(text)
            .context("MCP 写入未完成，请重新核对该项状态")?;
        ensure!(tracker.observe(&written).is_empty(), "回读 MCP 配置失败");
        let actual = Document::parse(target, written.text.as_deref().context(STALE)?)?;
        let expected = tracker.slots.get(id).context(STALE)?.now.as_ref();
        ensure!(
            matches!(actual.status(id, expected), "matched" | "absent"),
            "原生 MCP 配置核对失败"
        );
    }
    db.persist(target, tracker)
        .context("MCP 状态记录未完成，请重新核对该项状态")
}
