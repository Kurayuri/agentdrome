//! Scoped identity checks for an IPC endpoint and a child we still own.
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::verify_child;
