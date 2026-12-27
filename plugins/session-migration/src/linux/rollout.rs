//! Only the selected session's own canonical metadata is eligible for
//! rewriting. Raw JSON spans preserve every other byte, including CRLF,
//! historical working directories, user/tool text and large numeric values.
use super::model::{MAX_LOG, Thread, uuid};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use std::collections::BTreeSet;

const LINE: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
struct Record<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(borrow)]
    payload: &'a RawValue,
}

#[derive(Deserialize)]
struct Meta<'a> {
    id: Option<String>,
    session_id: Option<String>,
    forked_from_id: Option<String>,
    parent_thread_id: Option<String>,
    #[serde(borrow)]
    source: Option<&'a RawValue>,
    #[serde(borrow)]
    cwd: Option<&'a RawValue>,
    #[serde(borrow)]
    model_provider: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Event<'a> {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(borrow)]
    thread_settings: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Settings<'a> {
    #[serde(borrow)]
    model_provider_id: Option<&'a RawValue>,
}

pub struct Parsed {
    pub parent: Option<String>,
    pub history: BTreeSet<String>,
    pub rewritten: Option<Vec<u8>>,
}

impl Parsed {
    fn parent(&mut self, id: Option<&str>) -> Result<()> {
        if let Some(id) = id {
            ensure!(
                uuid(id) && self.parent.as_deref().is_none_or(|p| p == id),
                "日志与索引的分支不一致"
            );
            self.parent = Some(id.to_owned());
        }
        Ok(())
    }

    fn meta(&mut self, meta: &Meta<'_>) -> Result<()> {
        self.parent(meta.forked_from_id.as_deref())?;
        self.parent(meta.parent_thread_id.as_deref())?;
        if let Some(raw) = meta.source.filter(|s| s.get().starts_with('{')) {
            let source: Value = serde_json::from_str(raw.get())?;
            if let Some(id) = source.pointer("/subagent/thread_spawn/parent_thread_id") {
                self.parent(Some(id.as_str().context("无效分支来源")?))?;
            }
        }
        Ok(())
    }
}

// Each borrowed RawValue is a literal substring of the current input line.
// Replace exactly that span, never an equal string elsewhere in the document.
fn rewrite(line: &[u8], out: &mut Vec<u8>, mut changes: Vec<(&RawValue, &str)>) -> Result<()> {
    changes.sort_unstable_by_key(|(field, _)| field.get().as_ptr().addr());
    let mut cursor = 0;
    for (field, target) in changes {
        let raw = field.get().as_bytes();
        let start = raw
            .as_ptr()
            .addr()
            .checked_sub(line.as_ptr().addr())
            .context("无效元数据范围")?;
        let end = start.checked_add(raw.len()).context("无效元数据长度")?;
        ensure!(
            start >= cursor && line.get(start..end) == Some(raw),
            "元数据范围不匹配"
        );
        out.extend_from_slice(&line[cursor..start]);
        serde_json::to_writer(&mut *out, target)?;
        cursor = end;
    }
    out.extend_from_slice(&line[cursor..]);
    ensure!(out.len() as u64 <= MAX_LOG, "转换后的日志超过大小限制");
    Ok(())
}

fn field<'a>(
    changes: &mut Vec<(&'a RawValue, &'a str)>,
    value: Option<&'a RawValue>,
    old: &str,
    new: &'a str,
) -> Result<()> {
    let raw = value.context("缺少规范元数据")?;
    ensure!(
        serde_json::from_str::<String>(raw.get())? == old,
        "日志与索引的项目或供应商不一致"
    );
    if old != new {
        changes.push((raw, new));
    }
    Ok(())
}

pub fn parse(thread: &Thread, data: &[u8], project: &str, provider: &str) -> Result<Parsed> {
    let changed = thread.cwd != project || thread.model_provider != provider;
    let mut parsed = Parsed {
        parent: thread.parent_id.clone(),
        history: BTreeSet::new(),
        rewritten: changed.then(Vec::new),
    };
    let mut own = false;
    for line in data.split_inclusive(|&b| b == b'\n') {
        ensure!(line.len() <= LINE, "日志单行过长");
        let row: Record<'_> = serde_json::from_slice(line)?;
        ensure!(
            own || !parsed.history.is_empty() || row.kind == "session_meta",
            "日志缺少起始元数据"
        );
        ensure!(row.payload.get().starts_with('{'), "无效日志记录");
        let mut changes = Vec::new();
        match row.kind {
            "session_meta" => {
                let meta: Meta<'_> = serde_json::from_str(row.payload.get())?;
                let id = meta
                    .id
                    .as_deref()
                    .or(meta.session_id.as_deref())
                    .context("缺少会话 ID")?;
                ensure!(
                    uuid(id) && meta.session_id.as_deref().is_none_or(|other| other == id),
                    "无效的会话 ID"
                );
                if id == thread.id {
                    own = true;
                    parsed.meta(&meta)?;
                    field(&mut changes, meta.cwd, &thread.cwd, project)?;
                    field(
                        &mut changes,
                        meta.model_provider,
                        &thread.model_provider,
                        provider,
                    )?;
                } else {
                    // Inherited history may precede the selected session. A
                    // different final identity is never a safe resume target.
                    ensure!(!own && parsed.history.len() < 64, "日志会话归属不唯一");
                    parsed.history.insert(id.to_owned());
                }
            }
            "event_msg" => {
                if own {
                    let event: Event<'_> = serde_json::from_str(row.payload.get())?;
                    if event.kind.as_deref() == Some("thread_settings_applied")
                        && let Some(raw) = event.thread_settings
                    {
                        let settings: Settings<'_> = serde_json::from_str(raw.get())?;
                        if settings.model_provider_id.is_some() {
                            field(
                                &mut changes,
                                settings.model_provider_id,
                                &thread.model_provider,
                                provider,
                            )?;
                        }
                    }
                }
            }
            "response_item" | "turn_context" | "compacted" => {}
            _ => anyhow::bail!("不支持的日志格式"),
        }
        if let Some(output) = &mut parsed.rewritten {
            let before = output.len();
            rewrite(line, output, changes)?;
            ensure!(output.len() - before <= LINE, "转换后的行过长");
        }
    }
    ensure!(own, "日志中没有选定的会话");
    Ok(parsed)
}
