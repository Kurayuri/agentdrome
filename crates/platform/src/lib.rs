//! Local state diagnostics and child peer checks are separate from the
//! Linux backends that manage agents, private files and desktop processes.
#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
pub mod macos;
pub mod proxy;
pub mod state;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub mod peer;
#[cfg(windows)]
mod windows_acl;
#[cfg(windows)]
mod windows_identity;
#[cfg(windows)]
pub mod windows_state;

#[cfg(target_os = "linux")]
pub mod command;
#[cfg(target_os = "linux")]
pub mod desktop;
#[cfg(target_os = "linux")]
pub mod files;
#[cfg(target_os = "linux")]
pub mod launch;
#[cfg(target_os = "linux")]
pub mod probe;
#[cfg(target_os = "linux")]
pub mod process;
