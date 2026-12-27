//! CLI-only offline Codex migration. No login, client launch or turn submission.
#[cfg(target_os = "linux")]
mod manifest;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    agentdrome_plugin_sdk::serve(manifest::migration(), linux::handle)
}

#[cfg(not(target_os = "linux"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("unsupported_platform: 会话迁移当前仅支持 Linux")
}
