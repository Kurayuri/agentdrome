//! Native adapters identify exact source spans. Never reserialize a foreign
//! TOML/JSON document or guess which existing servers should be adopted.
mod agy;
mod codex;

use crate::catalog::{Install, Target};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeMap, ops::Range};

const INVALID: &str = "无法识别原生 MCP 配置，已保留原文件";

struct Span {
    value: Range<usize>,
    remove: Range<usize>,
    exact: bool,
}

enum Container {
    Toml,
    Empty,
    Json {
        end: usize,
        empty: bool,
        nested: bool,
    },
}

pub struct Document<'a> {
    raw: &'a str,
    container: Container,
    entries: BTreeMap<String, Span>,
}

impl Document<'_> {
    pub fn parse(target: Target, raw: &str) -> Result<Document<'_>> {
        match target {
            Target::Codex => codex::parse(raw),
            Target::Agy => agy::parse(raw),
        }
    }

    fn target(&self) -> Target {
        if matches!(self.container, Container::Toml) {
            Target::Codex
        } else {
            Target::Agy
        }
    }

    pub fn status(&self, id: &str, managed: Option<&Install>) -> &'static str {
        match (self.entries.get(id), managed) {
            (None, None) => "absent",
            (Some(_), None) => "unmanaged",
            (None, Some(_)) => "missing",
            (Some(span), Some(entry)) => {
                if span.exact
                    && self.raw.get(span.value.clone())
                        == Some(render(self.target(), entry).as_str())
                {
                    "matched"
                } else {
                    "modified"
                }
            }
        }
    }

    pub fn patch(
        &self,
        id: &str,
        before: Option<&Install>,
        after: Option<&Install>,
    ) -> Result<String> {
        ensure!(
            matches!(self.status(id, before), "absent" | "matched"),
            INVALID
        );
        let target = self.target();
        let mut updated = self.raw.to_owned();
        match (self.entries.get(id), after) {
            (Some(span), Some(entry)) => {
                updated.replace_range(span.value.clone(), &render(target, entry))
            }
            (Some(span), None) => updated.replace_range(span.remove.clone(), ""),
            (None, None) => (),
            (None, Some(entry)) => {
                let body = render(target, entry);
                let pair = format!("\"{id}\":{body}");
                match self.container {
                    Container::Toml => updated.push_str(&format!("\n{body}\n")),
                    Container::Empty => updated.push_str(&format!("{{\"mcpServers\":{{{pair}}}}}")),
                    Container::Json { end, empty, nested } => {
                        let field = if nested {
                            pair
                        } else {
                            format!("\"mcpServers\":{{{pair}}}")
                        };
                        let comma = if empty { "" } else { "," };
                        updated.insert_str(end, &format!("{comma}{field}"));
                    }
                }
            }
        }
        let result = Self::parse(target, &updated)?;
        ensure!(
            matches!(result.status(id, after), "matched" | "absent"),
            INVALID
        );
        ensure!(
            self.entries
                .keys()
                .filter(|k| *k != id)
                .eq(result.entries.keys().filter(|k| *k != id)),
            INVALID
        );
        Ok(updated)
    }
}

fn render(target: Target, entry: &Install) -> String {
    // Keep a deterministic field order even when another workspace binary
    // enables serde_json's preserve_order feature.
    let mut values = BTreeMap::new();
    let server = &entry.server;
    if let Some(program) = &entry.program {
        values.insert("command", json!(program.path));
        if !server.env_vars.is_empty() {
            values.insert("env_vars", json!(server.env_vars));
        }
    } else {
        values.insert("url", json!(server.url));
        if let Some(reference) = &server.bearer_token_env_var {
            values.insert("bearer_token_env_var", Value::String(reference.clone()));
        }
    }
    match target {
        Target::Agy => {
            values.insert("disabled", json!(!entry.enabled));
            serde_json::to_string(&values).expect("serializable fields")
        }
        Target::Codex => {
            values.insert("enabled", json!(entry.enabled));
            let mut text = format!("[mcp_servers.{}]", server.id);
            // Values are booleans, arrays of variable names or validated
            // strings, whose JSON quoting is compatible with basic TOML.
            for (key, value) in values {
                text.push_str(&format!("\n{key} = {value}"));
            }
            text
        }
    }
}
