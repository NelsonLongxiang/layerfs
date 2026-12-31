//! Windows process boundaries used by the Store and native clients.
#[path = "namespace.rs"]
mod namespace;
#[path = "wait.rs"]
mod wait;
#[path = "windows_stdio.rs"]
mod windows_stdio;
pub use namespace::pid_namespace;
pub use wait::{wait, wait_while};
pub use windows_stdio::isolate_cli_stdio;
