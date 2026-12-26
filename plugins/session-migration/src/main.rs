//! CLI-only offline Codex migration. No login, client launch or turn submission.
mod manifest;

#[cfg(target_os = "linux")]
mod linux;

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    let handler = linux::handle;
    #[cfg(not(target_os = "linux"))]
    let handler = |_: &mut agentdrome_plugin_sdk::Context, _: &agentdrome_plugin_sdk::Call| {
        anyhow::bail!("会话迁移当前仅支持 Linux")
    };
    agentdrome_plugin_sdk::serve(manifest::migration(), handler)
}
