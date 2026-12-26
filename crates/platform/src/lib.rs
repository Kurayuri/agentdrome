//! Operating-system integration for native agents. Process ownership, file
//! permissions and desktop lifecycle are implemented only for Linux.
pub mod proxy;
pub mod state;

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
