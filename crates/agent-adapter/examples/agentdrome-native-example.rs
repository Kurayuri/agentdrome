//! Optional Linux example for a distribution-approved local client.
//! Build both this example and the test distribution with the native-spec
//! example feature. No executable can be selected by the plugin.
#[cfg(target_os = "linux")]
mod native_example;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    native_example::serve()
}

#[cfg(not(target_os = "linux"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("The native adapter example requires Linux")
}
