//! A package is reviewed before discovery. Reject ambiguous JSON, including
//! duplicate keys inside schemas, and fields ignored by permissive v1 readers.
use super::{PackageManifest, invalid};
use agentdrome_contracts::Outcome;
use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::fmt;

struct Unique(Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        de.deserialize_any(Json).map(Self)
    }
}

struct Json;
impl<'de> Visitor<'de> for Json {
    type Value = Value;
    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("JSON without duplicate keys")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut result = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if result.contains_key(&key) {
                return Err(A::Error::custom("duplicate field"));
            }
            result.insert(key, map.next_value::<Unique>()?.0);
        }
        Ok(Value::Object(result))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut values = Vec::new();
        while let Some(item) = seq.next_element::<Unique>()? {
            values.push(item.0);
        }
        Ok(Value::Array(values))
    }
    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
}

fn fields(value: &Value, allowed: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|row| row.keys().all(|k| allowed.contains(&k.as_str())))
}

fn declaration(m: &Value) -> bool {
    fields(
        m,
        &[
            "id",
            "protocol",
            "name",
            "version",
            "description",
            "capabilities",
            "requires",
            "permissions",
            "apps",
            "instances",
            "navigation",
        ],
    ) && m["capabilities"].as_array().is_some_and(|caps| {
        caps.iter().all(|cap| {
            fields(
                cap,
                &[
                    "id",
                    "title",
                    "description",
                    "version",
                    "effect",
                    "input_schema",
                    "output_schema",
                    "visibility",
                    "resource",
                    "presentation",
                    "inject",
                ],
            )
        })
    })
}

pub(super) fn parse(bytes: &[u8]) -> Outcome<PackageManifest> {
    let malformed = || invalid("Malformed or unsupported package manifest");
    let Unique(value) = serde_json::from_slice(bytes).map_err(|_| malformed())?;
    if !value["components"]
        .as_array()
        .is_some_and(|rows| rows.iter().all(|row| declaration(&row["manifest"])))
    {
        return Err(malformed());
    }
    serde_json::from_value(value).map_err(|_| malformed())
}
