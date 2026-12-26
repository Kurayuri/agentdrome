//! Check the peer on a connection accepted from a child we launched.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::verify_child;
