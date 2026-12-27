//! Resource templates and native publications have different lifetimes.
//! All changes use the host's preview protocol. No client is executed.
#[cfg(target_os = "linux")]
mod manifest;

#[cfg(target_os = "linux")]
mod catalog;
#[cfg(target_os = "linux")]
mod deployment;
#[cfg(target_os = "linux")]
mod files;
#[cfg(target_os = "linux")]
mod operation;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    agentdrome_plugin_sdk::serve(manifest::resources(), operation::handle)
}

#[cfg(not(target_os = "linux"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("unsupported_platform: 本机资源管理当前仅支持 Linux")
}
