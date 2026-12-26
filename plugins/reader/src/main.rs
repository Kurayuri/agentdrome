//! Local reader for the conversational text in Codex rollouts.
#[cfg(target_os = "linux")]
mod manifest;

#[cfg(target_os = "linux")]
mod files;
#[cfg(target_os = "linux")]
mod library;
#[cfg(target_os = "linux")]
mod model;
#[cfg(target_os = "linux")]
mod rollout;
#[cfg(target_os = "linux")]
mod store;
#[cfg(all(target_os = "linux", test))]
mod tests;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    agentdrome_plugin_sdk::serve(manifest::reader(), library::handle)
}

#[cfg(not(target_os = "linux"))]
fn main() -> anyhow::Result<()> {
    // Never advertise session-content or a write capability without its backend.
    anyhow::bail!("unsupported_platform: 会话阅读器当前仅支持 Linux")
}
