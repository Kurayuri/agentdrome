//! Only two transformations are authorized. Preserve original JSON tokens for
//! every other value, including numbers inside arbitrary tool arguments.
use super::{Chain, Failure, Stage, input};
use crate::{REQUEST_LIMIT, Request, selector_ok};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use std::collections::BTreeMap;

type Fields<'a> = BTreeMap<String, &'a RawValue>;

fn same(a: &Fields<'_>, b: &Fields<'_>) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|(key, value)| b.get(key).is_some_and(|other| value.get() == other.get()))
}

fn redacted(before: Option<&RawValue>, after: Option<&RawValue>) -> bool {
    let mut keep = before
        .and_then(|v| serde_json::from_str::<Fields<'_>>(v.get()).ok())
        .unwrap_or_default();
    keep.retain(|key, _| matches!(key.as_str(), "user_id" | "safety_identifier"));
    if keep.is_empty() {
        return after.is_none();
    }
    after
        .and_then(|v| serde_json::from_str::<Fields<'_>>(v.get()).ok())
        .is_some_and(|current| same(&keep, &current))
}

fn permitted(stage: Stage, before: &[u8], after: &[u8]) -> bool {
    let (Ok(mut old), Ok(mut new)) = (
        serde_json::from_slice::<Fields<'_>>(before),
        serde_json::from_slice::<Fields<'_>>(after),
    ) else {
        return false;
    };
    let changed = match stage {
        Stage::Request => {
            old.remove("store");
            new.remove("store")
                .is_some_and(|value| value.get() == "false")
        }
        Stage::Privacy => redacted(old.remove("metadata"), new.remove("metadata")),
        Stage::Event => false,
    };
    changed && same(&old, &new)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Output<'a> {
    version: u8,
    body: &'a str,
}

fn output(reply: &Value) -> Option<Vec<u8>> {
    let result = Output::deserialize(reply).ok()?;
    if !reply.is_object()
        || result.version != 1
        || result.body.len() > REQUEST_LIMIT.div_ceil(3) * 4
    {
        return None;
    }
    let bytes = STANDARD.decode(result.body).ok()?;
    (bytes.len() <= REQUEST_LIMIT).then_some(bytes)
}

impl Chain {
    pub fn transform(
        &self,
        req: &Request,
        wire: &str,
        model: &str,
        body: &mut Vec<u8>,
        mut call: impl FnMut(&str, Value) -> anyhow::Result<Value>,
    ) -> Result<(), Failure> {
        if req.method != "POST" {
            return Ok(());
        }
        let mut steps = self
            .stages
            .iter()
            .copied()
            .take_while(|s| *s != Stage::Event)
            .peekable();
        if let Some(&stage) = steps.peek()
            && !super::unique::keys(body)
        {
            return Err(Failure { stage, status: 400 });
        }
        for stage in steps {
            let reply = call(stage.capability(), input(wire, body)).map_err(|_| stage.failure())?;
            let next = output(&reply).ok_or_else(|| stage.failure())?;
            if !super::unique::keys(&next)
                || !serde_json::from_slice::<Value>(&next)
                    .is_ok_and(|payload| selector_ok(wire, &req.path, &next, &payload, model))
                || !permitted(stage, body, &next)
            {
                return Err(stage.failure());
            }
            *body = next;
        }
        Ok(())
    }
}
