use crate::files::{digest, sha};
use anyhow::{Context as _, Result, bail, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MAX_DOCUMENT: usize = 32 * 1024;
pub const MARK: &str = "<!-- agentdrome:prompt:";

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Skill,
    Prompt,
}

impl Kind {
    pub fn input_file(self) -> &'static str {
        match self {
            Self::Skill => "SKILL.md",
            Self::Prompt => "PROMPT.md",
        }
    }

    pub fn target_file(self) -> &'static str {
        match self {
            Self::Skill => "SKILL.md",
            Self::Prompt => "AGENTS.md",
        }
    }
}

pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn version(raw: &str) -> Result<Version> {
    ensure!(
        raw.len() <= 64 && !raw.contains('+'),
        "版本号过长或含构建元数据"
    );
    Version::parse(raw).context("请使用 1.0.0 或 1.0.0-rc.1 一类的版本号")
}

// Only a small, unambiguous subset of the Markdown skill header is portable
// across the two clients. No executable metadata or sidecar is imported.
fn skill(id: &str, version: &str, content: &str) -> Result<()> {
    let mut lines = content.lines();
    ensure!(lines.next() == Some("---"), "技能须以 --- 开始");
    let (mut named, mut described, mut versioned) = (false, false, false);
    loop {
        let line = lines.next().context("技能头缺少结束标记 ---")?;
        if line == "---" {
            break;
        }
        ensure!(
            !line.contains(['\t', '\r', '\u{2028}', '\u{2029}']),
            "仅支持单行技能元数据"
        );
        let (field, value) = line.split_once(": ").context("仅支持单行技能元数据")?;
        let value = value.trim();
        let value = if let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\'')) {
            value[1..]
                .strip_suffix(quote)
                .filter(|s| !s.contains([quote, '\\']))
                .context("无效的技能引号")?
        } else {
            ensure!(
                !value.starts_with(['[', '{', '*', '&', '!', '|', '>', '#', '%', '@', '-', '?'])
                    && !value.contains(": ")
                    && !value.contains(" #")
                    && !value.ends_with(':')
                    && !matches!(
                        value.to_ascii_lowercase().as_str(),
                        "true" | "false" | "null" | "~" | "yes" | "no" | "on" | "off"
                    )
                    && value.parse::<f64>().is_err(),
                "技能元数据仅支持简单文本，含歧义的值请加引号"
            );
            value
        };
        match field {
            "name" if !named && value == id => named = true,
            "description"
                if !described && !value.trim().is_empty() && value.chars().count() <= 1024 =>
            {
                described = true
            }
            "version" if !versioned && value == version => versioned = true,
            _ => bail!("仅支持匹配 ID 和版本的 name、description 和可选 version，不得重复"),
        }
    }
    ensure!(
        named && described && lines.any(|line| !line.trim().is_empty()),
        "请填写技能名称、描述和正文"
    );
    Ok(())
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub source: String,
    pub revision: u64,
    pub version: String,
    pub sha256: String,
    pub content: String,
}

impl Record {
    pub fn validate(&self, id: &str, kind: Kind, latest: u64) -> Result<()> {
        version(&self.version)?;
        ensure!(
            valid_name(id) && valid_name(&self.source) && (1..=latest).contains(&self.revision),
            "资源 ID、来源或修订号无效"
        );
        ensure!(
            digest(&self.sha256) && self.sha256 == sha(&self.content),
            "资源内容与登记摘要不符"
        );
        ensure!(
            self.content.len() <= MAX_DOCUMENT
                && !self.content.trim().is_empty()
                && !self.content.contains(MARK)
                && !self
                    .content
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')),
            "仅接受 1 到 32768 字节的 Markdown，禁止控制字符或受管标记"
        );
        if kind == Kind::Skill {
            skill(id, &self.version, &self.content)?;
        }
        Ok(())
    }

    pub fn summary(&self) -> Value {
        json!({"source":self.source,"version":self.version,"revision":self.revision,
            "sha256":self.sha256,"bytes":self.content.len()})
    }

    pub fn block(&self, id: &str) -> String {
        format!(
            "\n\n{MARK}{id}:begin -->\n{}\n{MARK}{id}:end -->\n",
            self.content
        )
    }
}

/// A contiguous line hunk is deterministic and linear even for repetitive
/// input. Keep final newlines and carriage returns visible to the operator.
pub fn diff(old: &str, new: &str) -> Value {
    let old: Vec<_> = old.split_inclusive('\n').collect();
    let new: Vec<_> = new.split_inclusive('\n').collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    json!({"line":prefix+1,"removed":old[prefix..old.len()-suffix].concat(),
        "added":new[prefix..new.len()-suffix].concat()})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_skill_headers_and_names() {
        for name in [
            "",
            "..",
            "/tmp/file",
            "key.v1",
            "Upper",
            "-a",
            "a-",
            "a--b",
            "x\ny",
        ] {
            assert!(!valid_name(name));
        }
        let sample =
            "---\r\nname: demo-2\r\ndescription: \"项目: 检查\"\r\nversion: 1.2.3\r\n---\r\n正文";
        assert!(skill("demo-2", "1.2.3", sample).is_ok());
        assert!(skill("demo-2", "2.0.0", sample).is_err());
        for header in [
            "name: other",
            "description: x\nname: demo",
            "description: !!tag",
            "tools: exec",
            "description: >",
            "description: true",
            "description: 1234",
            "description: one\rtwo",
            "description: one\u{2028}two",
        ] {
            assert!(
                skill(
                    "demo",
                    "1.0.0",
                    &format!("---\nname: demo\n{header}\n---\ntext")
                )
                .is_err()
            );
        }
    }

    #[test]
    fn line_hunk_accounts_for_delimiters_without_unrelated_context() {
        assert_eq!(
            diff("first\nbefore\r\nlast", "first\nafter\nlast"),
            json!({"line":2,"removed":"before\r\n","added":"after\n"})
        );
        assert_eq!(
            diff("", "first\n"),
            json!({"line":1,"removed":"","added":"first\n"})
        );
        assert_eq!(diff("final", "final\n")["added"], "final\n");
    }
}
