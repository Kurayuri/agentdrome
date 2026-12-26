//! Validation shared by the terminal bridge and native adapter. Stored
//! settings can select a working directory and a small set of interactive
//! options. The executable, user input, and authorization remain separate.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, os::unix::fs::MetadataExt, path::PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub path: PathBuf,
    device: u64,
    inode: u64,
}

impl Project {
    pub fn inspect(path: PathBuf) -> Result<Self> {
        ensure!(
            path.is_absolute()
                && path
                    .to_str()
                    .is_some_and(|p| p.len() <= 4096 && !p.chars().any(char::is_control))
                && path.canonicalize().is_ok_and(|p| p == path),
            "请选择现有项目的真实绝对路径，不可使用符号链接"
        );
        let metadata = path.metadata().context("无法访问项目目录")?;
        ensure!(metadata.is_dir(), "项目路径必须是目录");
        Ok(Self {
            path,
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub project: Option<Project>,
    pub args: Vec<String>,
}

impl Settings {
    pub fn validate(&self, app: &str) -> Result<()> {
        ensure!(matches!(app, "codex" | "agy"), "不支持的本机应用");
        if let Some(project) = &self.project {
            ensure!(
                &Project::inspect(project.path.clone())? == project,
                "项目目录已改变，请重新保存实例"
            );
        }
        let mut seen = HashSet::new();
        let mut args = self.args.iter().map(String::as_str);
        while let Some(flag) = args.next() {
            ensure!(seen.insert(flag), "实例启动参数重复");
            match (app, flag) {
                (_, "--model") => {
                    let model = args.next().context("缺少模型 ID")?;
                    ensure!(
                        !model.is_empty()
                            && model.len() <= 160
                            && !model.starts_with(['-', '.', '/'])
                            && !model.starts_with("sk-")
                            && !model.contains("//")
                            && !model.contains("..")
                            && model
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"-_:./".contains(&b)),
                        "请使用有效的模型 ID"
                    );
                }
                ("codex", "--no-alt-screen") | ("agy", "--sandbox") => (),
                ("codex", "--sandbox") => ensure!(
                    args.next() == Some("read-only"),
                    "预存沙箱参数仅支持 read-only"
                ),
                ("agy", "--effort") => ensure!(
                    matches!(args.next(), Some("low" | "medium" | "high")),
                    "请选择 low、medium 或 high"
                ),
                _ => anyhow::bail!(
                    "不支持的实例启动参数。只能保存交互选项，每个参数和取值都需单独一项。"
                ),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn check(app: &str, args: &[&str]) -> bool {
        Settings {
            project: None,
            args: args.iter().map(|s| s.to_string()).collect(),
        }
        .validate(app)
        .is_ok()
    }

    #[test]
    fn stored_arguments_cannot_send_messages_or_select_a_different_profile() {
        assert!(check(
            "codex",
            &[
                "--no-alt-screen",
                "--model",
                "org/model",
                "--sandbox",
                "read-only"
            ]
        ));
        assert!(check(
            "agy",
            &["--sandbox", "--effort", "high", "--model", "test-model"]
        ));
        for invalid in [
            vec!["-p", "text"],
            vec!["--model", "--other"],
            vec!["--"],
            vec!["--model", "x", "message"],
            vec!["--model", "sk-private"],
            vec!["--model", "x", "--model", "y"],
            vec!["--sandbox", "danger-full-access"],
            vec!["--profile", "another"],
        ] {
            assert!(!check("codex", &invalid));
            assert!(!check("agy", &invalid));
        }
    }

    #[test]
    fn saved_directory_has_to_be_the_one_that_was_confirmed() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&project, &link).unwrap();
        assert!(Project::inspect(link).is_err());
        let spec = Settings {
            project: Some(Project::inspect(project.clone()).unwrap()),
            args: vec![],
        };
        assert!(spec.validate("codex").is_ok());
        std::fs::rename(&project, dir.path().join("earlier")).unwrap();
        std::fs::create_dir(&project).unwrap();
        assert!(spec.validate("codex").is_err());
    }
}
