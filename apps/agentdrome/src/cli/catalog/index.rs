//! All metadata is an untrusted declaration. Verify the host's normal v1
//! contract without spawning a plugin. Never choose an implicit release.
use super::files;
use agentdrome_contracts::{Manifest, PROTOCOL, valid_id};
use agentdrome_core::{CatalogEntry, check_manifest};
use anyhow::{Context, Result, ensure};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{MapAccess, SeqAccess, Visitor},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fmt, fs::File, path::Path};

const INVALID: &str = "Invalid plugin index. Check schema 1, unique releases and local file names";

pub(super) fn hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn version(s: &str) -> bool {
    valid_id(&s.replace('+', "-"))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Declaration {
    file: String,
    sha256: String,
    manifest: Manifest,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    schema: u16,
    source: String,
    plugins: Vec<Declaration>,
}

pub(crate) struct Index {
    dir: File,
    path: String,
    digest: String,
    data: Source,
}

impl Index {
    pub fn read(path: &Path) -> Result<Self> {
        let (dir, bytes) = files::declaration(path)?;
        let raw = serde_json::from_slice::<Strict>(&bytes)
            .map_err(|_| anyhow::anyhow!(INVALID))?
            .0;
        let data: Source =
            serde_json::from_value(raw.clone()).map_err(|_| anyhow::anyhow!(INVALID))?;
        // Protocol structs permit extensions on the live wire. The pinned
        // index format must not silently drop a field the reviewer relied on.
        ensure!(declared(&raw, &declaration(&data)), INVALID);
        ensure!(
            data.schema == 1 && valid_id(&data.source) && (1..=64).contains(&data.plugins.len()),
            INVALID
        );
        let mut releases = BTreeSet::new();
        for entry in &data.plugins {
            let m = &entry.manifest;
            ensure!(
                valid_id(&m.id)
                    && version(&m.version)
                    && releases.insert((&m.id, &m.version))
                    && valid_id(&entry.file)
                    && Some(entry.file.as_ref()) != path.file_name()
                    && hash(&entry.sha256),
                INVALID
            );
        }
        Ok(Self {
            dir,
            path: path.to_str().context(INVALID)?.into(),
            digest: format!("{:x}", Sha256::digest(bytes)),
            data,
        })
    }

    pub fn list(&self) -> Value {
        let plugins: Vec<_> = self
            .data
            .plugins
            .iter()
            .map(|entry| {
                let m = &entry.manifest;
                let error = check_manifest(m).err();
                json!({"id":m.id,"name":m.name,"version":m.version,"protocol":m.protocol,
                "file":entry.file,"sha256":entry.sha256,"permissions":m.permissions,
                "requires":m.requires,"apps":m.apps,"instances":m.instances,
                "capabilities":m.capabilities.iter().map(|c|&c.id).collect::<Vec<_>>(),
                "contract_valid":error.is_none(),"contract_error":error.map(|e|e.message)})
            })
            .collect();
        json!({"schema":1,"source":self.data.source,"index":self.path,"index_sha256":self.digest,
            "host_protocol":PROTOCOL,"programs_checked":false,"executed":false,"plugins":plugins})
    }

    pub fn select(self, id: &str, version: &str) -> Result<(CatalogEntry, File)> {
        let entry = self
            .data
            .plugins
            .into_iter()
            .find(|e| e.manifest.id == id && e.manifest.version == version)
            .context("The index contains no such plugin and exact version")?;
        let (file, size, actual_sha256) = files::program(&self.dir, &entry.file)?;
        Ok((
            CatalogEntry {
                source: self.data.source,
                index: self.path,
                index_sha256: self.digest,
                file: entry.file,
                size,
                sha256: entry.sha256,
                actual_sha256,
                manifest: entry.manifest,
            },
            file,
        ))
    }
}

// Capability omits an empty inject list on the wire. Accept an explicit []
// at that exact location without excusing unknown fields or changing schemas.
fn declaration(data: &Source) -> Value {
    let mut typed = json!(data);
    for (p, plugin) in data.plugins.iter().enumerate() {
        for (c, capability) in plugin.manifest.capabilities.iter().enumerate() {
            if capability.inject.is_empty() {
                typed["plugins"][p]["manifest"]["capabilities"][c]["inject"] = json!([]);
            }
        }
    }
    typed
}

fn declared(raw: &Value, typed: &Value) -> bool {
    match (raw, typed) {
        (Value::Object(a), Value::Object(b)) => a
            .iter()
            .all(|(k, v)| b.get(k).is_some_and(|t| declared(v, t))),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| declared(x, y))
        }
        _ => raw == typed,
    }
}

// serde_json::Value alone accepts duplicate keys. Reject them at all levels,
// including inside a capability schema and when one key uses JSON escapes.
struct Strict(Value);
impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Read;
        impl<'de> Visitor<'de> for Read {
            type Value = Strict;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON")
            }
            fn visit_unit<E>(self) -> Result<Strict, E> {
                Ok(Strict(Value::Null))
            }
            fn visit_bool<E>(self, v: bool) -> Result<Strict, E> {
                Ok(Strict(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Strict, E> {
                Ok(Strict(v.into()))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Strict, E> {
                Ok(Strict(v.into()))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Strict, E> {
                Ok(Strict(v.into()))
            }
            fn visit_str<E>(self, s: &str) -> Result<Strict, E> {
                Ok(Strict(s.into()))
            }
            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Strict, S::Error> {
                let mut values = vec![];
                while let Some(Strict(value)) = seq.next_element()? {
                    values.push(value);
                }
                Ok(Strict(Value::Array(values)))
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Strict, M::Error> {
                let mut values = serde_json::Map::new();
                while let Some((key, Strict(value))) = map.next_entry::<String, Strict>()? {
                    if values.insert(key, value).is_some() {
                        return Err(serde::de::Error::custom("duplicate field"));
                    }
                }
                Ok(Strict(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(Read)
    }
}
