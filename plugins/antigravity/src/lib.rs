#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(windows, target_os = "macos"))]
mod portable;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod quota_fields;

#[cfg(target_os = "linux")]
pub fn run(standalone: bool) -> anyhow::Result<()> {
    linux::run(standalone)
}

#[cfg(not(target_os = "linux"))]
pub fn run(standalone: bool) -> anyhow::Result<()> {
    #[cfg(any(windows, target_os = "macos"))]
    if !standalone {
        return portable::run();
    }
    agentdrome_agent_adapter::unavailable::serve(
        if standalone {
            "agy-managed"
        } else {
            "antigravity"
        },
        "agy",
        "Antigravity",
        "hub",
    )
}
