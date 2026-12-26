//! Local reader for the conversational text in Codex rollouts.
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

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    let handler = library::handle;
    #[cfg(not(target_os = "linux"))]
    let handler = |_: &mut agentdrome_plugin_sdk::Context, _: &agentdrome_plugin_sdk::Call| {
        anyhow::bail!("会话阅读器当前仅支持 Linux")
    };
    agentdrome_plugin_sdk::serve(manifest::reader(), handler)
}
