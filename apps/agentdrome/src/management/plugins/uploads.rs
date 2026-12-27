//! Short-lived, target-local slots. Uploads go to unnamed, non-executable
//! files. A digest-verified upload still cannot run until a separate approval.
use super::{Context, changed, denied, invalid, storage};
use crate::management::contract::{Owner, Scope};
use agentdrome_contracts::{Fault, Outcome, now};
use agentdrome_core::WebCandidate;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::File,
    io::{Seek, Write},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(600);
const MAX_FILE: u64 = 128 * 1024 * 1024;
const MAX_TOTAL: u64 = 256 * 1024 * 1024;
const SLOTS: usize = 8;
const PER_ACTOR: usize = 4;
pub const CHUNK: usize = 256 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::management) struct Upload {
    pub size: u64,
    pub sha256: String,
}

impl Upload {
    pub(in crate::management) fn validate(&self) -> Outcome<()> {
        if !(1..=MAX_FILE).contains(&self.size)
            || self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err(invalid());
        }
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
struct Principal {
    owner: Owner,
    session: String,
    generation: u64,
    node: String,
    revision: u64,
    connection: Option<String>,
    scope: Scope,
}

impl From<&Context<'_>> for Principal {
    fn from(ctx: &Context<'_>) -> Self {
        Self {
            owner: ctx.actor.owner.clone(),
            session: ctx.actor.session.clone(),
            generation: ctx.actor.generation,
            node: ctx.app.core.node.id.clone(),
            revision: ctx.revision,
            connection: ctx.source.map(str::to_owned),
            scope: ctx.scope.clone(),
        }
    }
}

enum Payload {
    Receiving {
        file: File,
        hash: Sha256,
        offset: u64,
    },
    Verified(File),
    Discovering,
    Inspected(Arc<WebCandidate>),
}

struct Slot {
    who: Principal,
    expires: Instant,
    expires_at: i64,
    source: Value,
    file: Upload,
    payload: Payload,
}

impl Slot {
    fn describe(&self, id: Uuid) -> Value {
        let offset = match self.payload {
            Payload::Receiving { offset, .. } => offset,
            _ => self.file.size,
        };
        json!({"id":id, "expires_at":self.expires_at,"size":self.file.size,"source":self.source,
            "sha256":self.file.sha256,"offset":offset,"complete":offset==self.file.size,
            "inspected":matches!(self.payload,Payload::Inspected(_))})
    }
}

type Slots = HashMap<Uuid, Slot>;

#[derive(Default)]
pub struct Uploads(Mutex<Slots>);

fn lookup<'a>(slots: &'a mut Slots, ctx: &Context<'_>, id: Uuid) -> Outcome<&'a mut Slot> {
    slots
        .get_mut(&id)
        .filter(|slot| slot.who == Principal::from(ctx))
        .ok_or_else(denied)
}

impl Uploads {
    fn slots(&self) -> Outcome<MutexGuard<'_, Slots>> {
        let mut slots = self.0.lock().map_err(storage)?;
        slots.retain(|_, slot| slot.expires > Instant::now());
        Ok(slots)
    }

    pub fn prune(&self) {
        drop(self.slots());
    }

    fn reserve(
        &self,
        ctx: &Context<'_>,
        source: Value,
        file: Upload,
        payload: Payload,
    ) -> Outcome<Value> {
        file.validate()?;
        ctx.check()?;
        let mut slots = self.slots()?;
        let who = Principal::from(ctx);
        if slots.len() >= SLOTS
            || slots.contains_key(&ctx.operation)
            || slots.values().filter(|s| s.who.owner == who.owner).count() >= PER_ACTOR
            || slots.values().map(|s| s.file.size).sum::<u64>() + file.size > MAX_TOTAL
        {
            return Err(Fault::new("busy", "Too many pending uploads"));
        }
        let slot = Slot {
            who,
            expires: Instant::now() + TTL,
            expires_at: now() + TTL.as_secs() as i64,
            source,
            file,
            payload,
        };
        let entry = slot.describe(ctx.operation);
        slots.insert(ctx.operation, slot);
        Ok(entry)
    }

    pub(in crate::management) fn begin(&self, ctx: &Context<'_>, upload: Upload) -> Outcome<Value> {
        let file = tempfile::tempfile_in(ctx.app.core.store().home()).map_err(storage)?;
        self.reserve(
            ctx,
            if ctx.action.id == "plugins.package_upload" {
                json!({"kind":"package"})
            } else {
                json!({"kind":"upload"})
            },
            upload,
            Payload::Receiving {
                file,
                hash: Sha256::new(),
                offset: 0,
            },
        )
    }

    pub(super) fn catalog(
        &self,
        ctx: &Context<'_>,
        upload: Upload,
        source: Value,
    ) -> Outcome<Value> {
        self.reserve(ctx, source, upload, Payload::Discovering)
    }

    pub(in crate::management) fn list(&self, ctx: &Context<'_>) -> Outcome<Vec<Value>> {
        let who = Principal::from(ctx);
        Ok(self
            .slots()?
            .iter()
            .filter(|(_, slot)| slot.who == who && !matches!(slot.payload, Payload::Discovering))
            .map(|(id, s)| s.describe(*id))
            .collect())
    }

    /// A catalog upload cannot be discovered or installed. A clone is read
    /// using positional I/O, so concurrent previews never share a cursor.
    pub(in crate::management) fn snapshot(
        &self,
        ctx: &Context<'_>,
        id: Uuid,
        digest: &str,
    ) -> Outcome<File> {
        let mut slots = self.slots()?;
        let slot = lookup(&mut slots, ctx, id)?;
        if slot.file.sha256 != digest
            || !matches!(ctx.action.id, "catalog.import" | "pricing.import")
        {
            return Err(changed());
        }
        let Payload::Verified(file) = &slot.payload else {
            return Err(changed());
        };
        file.try_clone().map_err(storage)
    }

    pub(super) fn verified(
        &self,
        ctx: &Context<'_>,
        id: Uuid,
        digest: &str,
        take: bool,
    ) -> Outcome<(Value, Option<File>)> {
        let mut slots = self.slots()?;
        let slot = lookup(&mut slots, ctx, id)?;
        if slot.file.sha256 != digest
            || slot.source["kind"] != "upload"
            || !matches!(slot.payload, Payload::Verified(_))
        {
            return Err(changed());
        }
        let summary = slot.describe(id);
        let file = if take {
            let Payload::Verified(file) =
                std::mem::replace(&mut slot.payload, Payload::Discovering)
            else {
                return Err(changed());
            };
            Some(file)
        } else {
            None
        };
        Ok((summary, file))
    }

    /// Clones share a cursor. Directory parsing uses positional reads only.
    #[cfg(target_os = "linux")]
    pub(super) fn package(&self, ctx: &Context<'_>, id: Uuid, digest: &str) -> Outcome<File> {
        let mut slots = self.slots()?;
        let slot = lookup(&mut slots, ctx, id)?;
        if slot.file.sha256 != digest || slot.source["kind"] != "package" {
            return Err(changed());
        }
        let Payload::Verified(file) = &slot.payload else {
            return Err(changed());
        };
        file.try_clone().map_err(storage)
    }

    pub(in crate::management) fn write_chunk(
        &self,
        ctx: &Context<'_>,
        id: Uuid,
        offset: u64,
        data: String,
    ) -> Outcome<Value> {
        if data.is_empty() || data.len() > CHUNK.div_ceil(3) * 4 {
            return Err(invalid());
        }
        let bytes = STANDARD.decode(data).map_err(|_| invalid())?;
        let mut slots = self.slots()?;
        lookup(&mut slots, ctx, id)?;
        ctx.check()?;
        append(&mut slots, id, offset, &bytes)
    }

    pub(super) fn store(
        &self,
        ctx: &Context<'_>,
        id: Uuid,
        program: WebCandidate,
    ) -> Outcome<Value> {
        let mut slots = self.slots()?;
        let slot = lookup(&mut slots, ctx, id)?;
        if !matches!(slot.payload, Payload::Discovering) {
            return Err(changed());
        }
        slot.payload = Payload::Inspected(Arc::new(program));
        Ok(slot.describe(id))
    }

    pub(super) fn inspected(
        &self,
        ctx: &Context<'_>,
        id: Uuid,
        digest: &str,
    ) -> Outcome<(Value, Arc<WebCandidate>)> {
        let mut slots = self.slots()?;
        let slot = lookup(&mut slots, ctx, id)?;
        let Payload::Inspected(program) = &slot.payload else {
            return Err(changed());
        };
        if slot.file.sha256 != digest {
            return Err(changed());
        }
        Ok((slot.describe(id), Arc::clone(program)))
    }

    pub(super) fn take(&self, ctx: &Context<'_>, id: Uuid, digest: &str) -> Outcome<WebCandidate> {
        let mut slots = self.slots()?;
        let slot = lookup(&mut slots, ctx, id)?;
        let Payload::Inspected(program) = &slot.payload else {
            return Err(changed());
        };
        if slot.file.sha256 != digest || Arc::strong_count(program) != 1 {
            return Err(changed());
        }
        let Some(Slot {
            payload: Payload::Inspected(program),
            ..
        }) = slots.remove(&id)
        else {
            return Err(changed());
        };
        Arc::try_unwrap(program).map_err(|_| changed())
    }

    pub(in crate::management) fn discard(
        &self,
        ctx: &Context<'_>,
        id: Uuid,
        apply: bool,
    ) -> Outcome<Value> {
        let mut slots = self.slots()?;
        let entry = lookup(&mut slots, ctx, id)?.describe(id);
        if apply {
            slots.remove(&id);
        }
        Ok(entry)
    }
}

fn append(slots: &mut Slots, id: Uuid, offset: u64, bytes: &[u8]) -> Outcome<Value> {
    let slot = slots.get_mut(&id).ok_or_else(denied)?;
    let Payload::Receiving {
        file,
        hash,
        offset: cursor,
    } = &mut slot.payload
    else {
        return Err(changed());
    };
    if *cursor != offset
        || bytes.is_empty()
        || bytes.len() as u64 != (slot.file.size - offset).min(CHUNK as u64)
    {
        return Err(changed());
    }
    if let Err(error) = file.write_all(bytes) {
        slots.remove(&id);
        return Err(storage(error));
    }
    hash.update(bytes);
    *cursor += bytes.len() as u64;
    let offset = *cursor;
    let complete = offset == slot.file.size;
    if complete {
        let Payload::Receiving { mut file, hash, .. } =
            std::mem::replace(&mut slot.payload, Payload::Discovering)
        else {
            return Err(changed());
        };
        if format!("{:x}", hash.finalize()) != slot.file.sha256 || file.rewind().is_err() {
            slots.remove(&id);
            return Err(changed());
        }
        slot.payload = Payload::Verified(file);
    }
    Ok(json!({"id":id,"offset":offset,"complete":complete}))
}

pub fn upload_chunk(ctx: &Context<'_>, id: Uuid, offset: u64, data: String) -> Outcome<Value> {
    if ctx.action.id != "plugins.upload" || ctx.scope != &Scope::default() {
        return Err(invalid());
    }
    ctx.app
        .management
        .uploads
        .write_chunk(ctx, id, offset, data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;

    fn sample(expected: &[u8]) -> Slot {
        Slot {
            who: Principal {
                owner: Owner {
                    issuer: "hub".into(),
                    operator: "op".into(),
                },
                session: "first".into(),
                generation: 1,
                node: "target".into(),
                revision: 1,
                connection: Some("first".into()),
                scope: Scope::default(),
            },
            expires: Instant::now() + TTL,
            expires_at: 0,
            source: json!({"kind":"upload"}),
            file: Upload {
                size: expected.len() as u64,
                sha256: format!("{:x}", Sha256::digest(expected)),
            },
            payload: Payload::Receiving {
                file: tempfile::tempfile().unwrap(),
                hash: Sha256::new(),
                offset: 0,
            },
        }
    }

    #[test]
    fn only_the_exact_verified_sequence_can_be_consumed() {
        let bytes = vec![17; CHUNK + 1];
        let id = Uuid::new_v4();
        let mut slots = HashMap::from([(id, sample(&bytes))]);
        for (offset, data) in [
            (1, bytes.as_slice()),
            (0, &bytes[..1]),
            (0, bytes.as_slice()),
        ] {
            assert!(append(&mut slots, id, offset, data).is_err());
        }
        assert_eq!(
            append(&mut slots, id, 0, &bytes[..CHUNK]).unwrap()["complete"],
            false
        );
        assert!(append(&mut slots, id, 0, &bytes[..CHUNK]).is_err());
        assert!(append(&mut slots, id, CHUNK as u64, &[18]).is_err());
        assert!(slots.is_empty(), "digest mismatch did not remove slot");

        slots.insert(id, sample(&bytes));
        append(&mut slots, id, 0, &bytes[..CHUNK]).unwrap();
        assert_eq!(
            append(&mut slots, id, CHUNK as u64, &[17]).unwrap()["complete"],
            true
        );
        assert!(append(&mut slots, id, bytes.len() as u64, &[0]).is_err());
        let Payload::Verified(mut file) = slots.remove(&id).unwrap().payload else {
            panic!()
        };
        let mut result = Vec::new();
        file.read_to_end(&mut result).unwrap();
        assert_eq!(bytes, result);
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o111, 0);
    }

    #[test]
    fn declaration_bounds_and_expiry_are_mandatory() {
        for (size, digest) in [(0, "a"), (MAX_FILE + 1, "a"), (1, "A"), (1, "g")] {
            assert!(
                Upload {
                    size,
                    sha256: digest.repeat(64)
                }
                .validate()
                .is_err()
            );
        }
        let id = Uuid::new_v4();
        let uploads = Uploads::default();
        let mut item = sample(&[42]);
        item.expires = Instant::now();
        uploads.0.lock().unwrap().insert(id, item);
        uploads.prune();
        assert!(uploads.0.lock().unwrap().is_empty());
    }
}
