//! Validate without flattening duplicate keys. Re-encode only the top-level
//! object. Nested text, tool arguments and numeric literals stay byte-exact.
use crate::Stage;
use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    fmt,
};

struct Unique;

impl<'de> DeserializeSeed<'de> for Unique {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<(), D::Error> {
        de.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Unique {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON with unique names")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        let mut seen = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key) {
                return Err(M::Error::custom("duplicate name"));
            }
            map.next_value_seed(Unique)?;
        }
        Ok(())
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut values: S) -> Result<(), S::Error> {
        while values.next_element_seed(Unique)?.is_some() {}
        Ok(())
    }

    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }
    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
}

pub fn object(bytes: &[u8]) -> bool {
    let mut parser = serde_json::Deserializer::from_slice(bytes);
    parser.deserialize_map(Unique).is_ok() && parser.end().is_ok()
}

pub fn transform(bytes: &[u8], stage: Stage) -> Option<Cow<'_, [u8]>> {
    if !object(bytes) {
        return None;
    }
    let retained;
    let mut fields: BTreeMap<String, &RawValue> = serde_json::from_slice(bytes).ok()?;
    // Gemini countTokens also accepts a nested model. Its two spellings
    // select the same field and must not compete in a single request.
    if fields.contains_key("generateContentRequest")
        && fields.contains_key("generate_content_request")
    {
        return None;
    }
    match stage {
        Stage::Metadata => {
            let Some(metadata) = fields.remove("metadata") else {
                return Some(Cow::Borrowed(bytes));
            };
            // Some protocols use metadata for safety identifiers. Keep
            // those exact fields, including their original JSON values.
            if metadata.get().starts_with('{') {
                let mut keep: BTreeMap<String, &RawValue> =
                    serde_json::from_str(metadata.get()).ok()?;
                let before = keep.len();
                keep.retain(|k, _| matches!(k.as_str(), "user_id" | "safety_identifier"));
                if !keep.is_empty() {
                    if keep.len() == before {
                        return Some(Cow::Borrowed(bytes));
                    }
                    retained = serde_json::to_vec(&keep).ok()?;
                    fields.insert("metadata".into(), serde_json::from_slice(&retained).ok()?);
                }
            }
        }
        Stage::Store => {
            if fields.get("store").is_some_and(|v| v.get() == "false") {
                return Some(Cow::Borrowed(bytes));
            }
            fields.insert("store".into(), serde_json::from_str("false").ok()?);
        }
        Stage::Events => return None,
    }
    serde_json::to_vec(&fields).ok().map(Cow::Owned)
}
