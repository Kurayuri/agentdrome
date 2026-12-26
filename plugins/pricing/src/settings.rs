//! Local, explicit selection rules. Only the opt-in rules implementation
//! accepts non-exact matches. No name heuristic runs in the default plugin.
use crate::{Policy, storage};
use agentdrome_metrics::{money, text};
use agentdrome_plugin_sdk::Call;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{cmp::Reverse, collections::BTreeMap, fs, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Prefix,
    Glob,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pattern {
    kind: Kind,
    pattern: String,
    model: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    aliases: BTreeMap<String, String>,
    pub provider_multipliers: BTreeMap<String, String>,
    pub tier_multipliers: BTreeMap<String, String>,
    patterns: Vec<Pattern>,
}

impl Settings {
    pub(super) fn effective(&self, policy: Policy) -> Policy {
        if policy == Policy::Rules && self.patterns.is_empty() {
            Policy::Strict
        } else {
            policy
        }
    }

    pub(super) fn counts(&self) -> [usize; 4] {
        [
            self.aliases.len(),
            self.provider_multipliers.len(),
            self.tier_multipliers.len(),
            self.patterns.len(),
        ]
    }

    pub(super) fn validate(&self, policy: Policy) -> Result<()> {
        ensure!(
            self.patterns.is_empty() || policy == Policy::Rules,
            "prefix and glob rules require the price-rules plugin"
        );
        ensure!(self.patterns.len() <= 256, "too many matching rules");
        for pattern in &self.patterns {
            text(&pattern.pattern)?;
            text(&pattern.model)?;
        }
        for (alias, model) in &self.aliases {
            text(alias)?;
            text(model)?;
        }
        for (key, factor) in self
            .provider_multipliers
            .iter()
            .chain(&self.tier_multipliers)
        {
            text(key)?;
            money(factor)?;
        }
        Ok(())
    }

    pub fn load(dir: &Path, policy: Policy) -> Result<Self> {
        let settings: Self = match fs::read(dir.join("rules.json")) {
            Ok(data) => serde_json::from_slice(&data)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(e.into()),
        };
        settings.validate(policy)?;
        Ok(settings)
    }

    pub fn resolve<'a>(&'a self, raw: &'a str, exact: bool) -> (&'a str, &'static str) {
        if let Some(model) = self.aliases.get(raw) {
            return (model, "alias");
        }
        if exact {
            return (raw, "exact");
        }
        // Prefix matches a complete segment. Among equal-specificity rules,
        // min_by_key keeps the user's first match.
        let matched = self
            .patterns
            .iter()
            .filter(|r| match r.kind {
                Kind::Prefix => raw
                    .strip_prefix(&r.pattern)
                    .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('-')),
                Kind::Glob => glob(&r.pattern, raw),
            })
            .min_by_key(|r| {
                let literals = r
                    .pattern
                    .chars()
                    .filter(|c| r.kind == Kind::Prefix || !matches!(c, '*' | '?'))
                    .count();
                (r.kind, Reverse(literals))
            });
        match matched {
            Some(r) => (
                &r.model,
                if r.kind == Kind::Glob {
                    "glob"
                } else {
                    "prefix"
                },
            ),
            None => (raw, "exact"),
        }
    }
}

// Unicode scalars, with '*' and '?' only. The last star's remaining suffix
// is the only retry point. There is no recursion on user-supplied patterns.
fn glob(pattern: &str, value: &str) -> bool {
    let mut input = value.chars().peekable();
    let mut rule = pattern.chars().peekable();
    let mut repeat = None;
    while let Some(&actual) = input.peek() {
        match rule.next() {
            Some('*') => repeat = Some((rule.clone(), input.clone())),
            Some(c) if c == '?' || actual == c => {
                input.next();
            }
            _ => {
                let Some((suffix, rest)) = &mut repeat else {
                    return false;
                };
                if rest.next().is_none() {
                    return false;
                }
                input = rest.clone();
                rule = suffix.clone();
            }
        }
    }
    rule.all(|ch| ch == '*')
}

pub fn schema(policy: Policy) -> Value {
    let mut schema = json!({"type":"object","additionalProperties":false,"minProperties":1,
    "properties":{
        "aliases":{"type":"object","title":"模型别名 → 计价模型（JSON 对象）"},
        "provider_multipliers":{"type":"object","title":"供应商 ID → 倍率字符串"},
        "tier_multipliers":{"type":"object","title":"模型@档位 → 倍率字符串（仅无档位价时）"}
    }});
    if policy == Policy::Rules {
        schema["properties"]["patterns"] =
            json!({"type":"array","title":"模型匹配规则（按 kind、pattern、model 指定）"});
    }
    schema
}

pub fn configure(dir: &Path, call: &Call, policy: Policy) -> Result<Value> {
    let _lock = storage::lock(dir, call)?;
    let before = Settings::load(dir, policy)?;
    let mut next = serde_json::to_value(&before)?;
    let patch = call
        .input
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("expected settings"))?;
    for (key, value) in patch {
        next[key] = value.clone();
    }
    let after: Settings = serde_json::from_value(next)?;
    after.validate(policy)?;
    let change = json!({"before":before, "after":after,
        "message":"只替换填写的规则组。既有金额和原始观测不变。"});
    if storage::confirmed(call, &change)? {
        storage::store(dir, "rules.json", &after)?;
    }
    Ok(change)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_opt_in_deterministic_and_use_whole_segments() {
        let settings: Settings = serde_json::from_value(json!({
            "aliases":{"gpt-1":"alias"},
            "patterns":[
                {"kind":"glob","pattern":"gpt-*","model":"broad"},
                {"kind":"prefix","pattern":"gpt-1","model":"prefix"},
                {"kind":"prefix","pattern":"gpt-1-v","model":"narrow"},
                {"kind":"glob","pattern":"gpt-*-test","model":"specific"}
            ]
        }))
        .unwrap();
        assert!(settings.validate(Policy::Strict).is_err());
        settings.validate(Policy::Rules).unwrap();
        assert_eq!(settings.resolve("gpt-1", true), ("alias", "alias"));
        assert_eq!(settings.resolve("gpt-1-v", true), ("gpt-1-v", "exact"));
        assert_eq!(settings.resolve("gpt-1-v-dev", false), ("narrow", "prefix"));
        assert_eq!(settings.resolve("gpt-1-test", false), ("prefix", "prefix"));
        assert_eq!(settings.resolve("gpt-11-test", false), ("specific", "glob"));
        assert!(glob("a?-[z]*", "a雪-[z]"));
        assert!(glob("*测试*b?", "a测试ccbé"));
        assert!(!glob("a?", "a"));
        assert!(!glob("*z", "abc"));
    }
}
