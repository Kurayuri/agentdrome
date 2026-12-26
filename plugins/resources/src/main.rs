//! Resource templates and native publications have different lifetimes.
//! All changes use the host's preview protocol. No client is executed.
mod manifest;

#[cfg(target_os = "linux")]
mod catalog;
#[cfg(target_os = "linux")]
mod deployment;
#[cfg(target_os = "linux")]
mod files;
#[cfg(target_os = "linux")]
mod operation;

use agentdrome_plugin_sdk::serve;
use anyhow::Result;

#[cfg(target_os = "linux")]
fn main() -> Result<()> {
    serve(manifest::resources(), operation::handle)
}

#[cfg(not(target_os = "linux"))]
fn main() -> Result<()> {
    serve(manifest::resources(), |_, _| {
        anyhow::bail!("当前平台不支持本机资源管理")
    })
}
