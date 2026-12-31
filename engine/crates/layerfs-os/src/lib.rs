//! What this kernel reports: the local process identity the home and the
//! drivers share (`process`), the macOS mount table under a deadline and
//! bounded host-name resolution (`network`) and the Sandbox runtime layer
//! the process runs under (`runtime`), and on Linux what lets other
//! identities enter a host mount (`share`).
// unsafe only in process/darwin.rs (macOS process facts come from
// proc_pidinfo, a system call: `ps` is setuid, which Seatbelt refuses),
// process/inherit.rs (a spawned child's descriptors marked close-on-exec
// between fork and exec, #833), process/exit_on.rs (a signal handler
// that ends the process with a chosen code, layerfs-project#373) and
// process/trim.rs (glibc's malloc_trim, layerfs-project#352), and
// windows_credential.rs (current-user records), process/windows_stdio.rs
// (standalone CLI only) and windows_store/native.rs (private NTFS identity, locking and reclamation).
#![deny(unsafe_code)]
#![deny(missing_docs)]
#[cfg(unix)]
pub mod accept;
pub mod clock;
#[cfg(target_os = "macos")]
pub(crate) mod mount_table;
pub mod network;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod process;
#[cfg(windows)]
#[path = "process/windows.rs"]
pub mod process;
pub mod random;
pub mod runtime;
pub mod share;
#[cfg(windows)]
pub mod windows_credential;
#[cfg(windows)]
pub mod windows_store;
