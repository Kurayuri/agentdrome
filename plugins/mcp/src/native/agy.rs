//! Preserve all native JSON outside the selected member, including numeric
//! literals and whitespace. MapAccess exposes duplicate and escaped keys.
use super::{Container, Document, INVALID, Span};
use anyhow::{Context, Result, ensure};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};
use serde_json::value::RawValue;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

struct Object<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Object<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Collect;
        impl<'de> Visitor<'de> for Collect {
            type Value = Object<'de>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut fields = vec![];
                let mut keys = BTreeSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !keys.insert(key.clone()) {
                        return Err(serde::de::Error::custom("duplicate field"));
                    }
                    fields.push((key, map.next_value::<&'de RawValue>()?));
                }
                Ok(Object(fields))
            }
        }
        d.deserialize_map(Collect)
    }
}

fn offset(raw: &str, value: &RawValue) -> Result<usize> {
    let start = (value.get().as_ptr() as usize)
        .checked_sub(raw.as_ptr() as usize)
        .context(INVALID)?;
    ensure!(
        raw.get(start..start + value.get().len()) == Some(value.get()),
        INVALID
    );
    Ok(start)
}

pub(super) fn parse(raw: &str) -> Result<Document<'_>> {
    let mut entries = BTreeMap::new();
    if raw.trim_matches([' ', '\t', '\r', '\n']).is_empty() {
        return Ok(Document {
            raw,
            container: Container::Empty,
            entries,
        });
    }
    let Object(root) = serde_json::from_str(raw).context(INVALID)?;
    ensure!(
        !root
            .iter()
            .any(|(k, _)| matches!(k.as_str(), "mcp_servers" | "servers")),
        INVALID
    );
    let Some((_, servers)) = root.iter().find(|(key, _)| key == "mcpServers") else {
        let container = Container::Json {
            end: raw.rfind('}').context(INVALID)?,
            empty: root.is_empty(),
            nested: false,
        };
        return Ok(Document {
            raw,
            container,
            entries,
        });
    };
    let Object(values) = serde_json::from_str(servers.get()).context(INVALID)?;
    let start = offset(raw, servers)?;
    let container = Container::Json {
        end: start + servers.get().len() - 1,
        empty: values.is_empty(),
        nested: true,
    };
    let mut prior = start + 1;
    for (index, (key, obj)) in values.iter().enumerate() {
        // Every server is an object. Never coerce malformed native entries.
        let _: Object<'_> = serde_json::from_str(obj.get()).context(INVALID)?;
        let value_start = offset(raw, obj)?;
        let end = value_start + obj.get().len();
        let remove = if index > 0 {
            let comma = raw[prior..value_start].find(',').context(INVALID)?;
            prior + comma..end
        } else {
            let key_start = prior + raw[prior..value_start].find('"').context(INVALID)?;
            let tail = if values.len() > 1 {
                end + raw[end..].find(',').context(INVALID)? + 1
            } else {
                end
            };
            key_start..tail
        };
        entries.insert(
            key.clone(),
            Span {
                value: value_start..end,
                remove,
                exact: true,
            },
        );
        prior = end;
    }
    Ok(Document {
        raw,
        container,
        entries,
    })
}
