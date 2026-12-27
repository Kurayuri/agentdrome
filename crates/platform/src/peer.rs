//! Scoped identity checks for an IPC endpoint and a child we still own.
//! They do not grant permission to use any native service.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::verify_child;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::verify_child;
