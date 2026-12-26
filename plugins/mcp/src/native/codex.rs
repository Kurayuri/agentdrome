use super::{Container, Document, INVALID, Span};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;
use toml_edit::ImDocument;

pub(super) fn parse(raw: &str) -> Result<Document<'_>> {
    let doc = ImDocument::parse(raw).context(INVALID)?;
    let root = doc.as_table();
    ensure!(
        !root.contains_key("mcpServers")
            && root.get("mcp").and_then(|v| v.get("servers")).is_none(),
        INVALID
    );
    let mut entries = BTreeMap::new();
    if let Some(servers) = root.get("mcp_servers") {
        // Inline/dotted containers cannot be extended by appending a table.
        let servers = servers.as_table().context(INVALID)?;
        ensure!(!servers.is_dotted(), INVALID);
        for (id, item) in servers {
            ensure!(item.is_table_like(), INVALID);
            let value = item.span().unwrap_or(0..0);
            let mut remove = value.clone();
            let own_lines =
                raw[..value.start].ends_with('\n') && raw[value.end..].starts_with('\n');
            if own_lines {
                remove.end += 1;
                // Avoid joining lines if the user added text on both sides.
                let start = value.start - 1;
                if start == 0
                    || raw[..start].ends_with('\n')
                    || remove.end == raw.len()
                    || raw[remove.end..].starts_with('\n')
                {
                    remove.start = start;
                }
            }
            let exact = own_lines
                && item
                    .as_table()
                    .is_some_and(|t| !t.is_dotted() && t.iter().all(|(_, v)| v.is_value()));
            // A new subtable may be located elsewhere in the document.
            // Such additions must invalidate ownership of the original block.
            entries.insert(
                id.to_owned(),
                Span {
                    value,
                    remove,
                    exact,
                },
            );
        }
    }
    Ok(Document {
        raw,
        container: Container::Toml,
        entries,
    })
}
