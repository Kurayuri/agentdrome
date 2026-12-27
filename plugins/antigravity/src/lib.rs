#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub fn run(standalone: bool) -> anyhow::Result<()> {
    linux::run(standalone)
}

#[cfg(not(target_os = "linux"))]
pub fn run(standalone: bool) -> anyhow::Result<()> {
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
