//! A Sandbox's Workspaces: the `workspace` calls, the executing side of
//! them and the unmount guard.
#![forbid(unsafe_code)]
#[cfg(unix)]
pub mod answers;
#[cfg(unix)]
pub mod exec;
#[cfg(unix)]
pub mod list;
#[cfg(unix)]
pub mod machine;
#[cfg(unix)]
pub mod route;

/// The local Windows disk owner and independent clients.
#[cfg(windows)]
pub mod winfsp;
