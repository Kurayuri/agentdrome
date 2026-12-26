#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    linux::run()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!(
        "unsupported_platform: Workspace profiles currently require the Linux client adapters."
    );
    std::process::exit(1);
}
