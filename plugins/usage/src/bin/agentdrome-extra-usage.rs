//! Optional session readers. Installing them does not enable client management.
#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    agentdrome_usage::run_extra()
}

#[cfg(not(target_os = "linux"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("unsupported_platform: 其他应用会话采集当前仅支持 Linux")
}
