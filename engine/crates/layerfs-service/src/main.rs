//! Windows foreground owner, controlled by its original pipes or by
//! authenticated one-call connections for independent CLI and SDK clients.
#![forbid(unsafe_code)]
use std::process::ExitCode;

#[cfg(windows)]
mod disk;
#[cfg(windows)]
mod foreground;
#[cfg(windows)]
mod listener;
#[cfg(windows)]
mod owner;
#[cfg(windows)]
mod pipe;
#[cfg(windows)]
mod slot;

#[cfg(windows)]
fn main() -> ExitCode {
    let mode = std::env::args_os().nth(1);
    let result = if mode.as_deref() == Some(std::ffi::OsStr::new("--winfsp-control")) {
        listener::run()
    } else if mode.as_deref() == Some(std::ffi::OsStr::new("--winfsp-disk")) {
        disk::run()
    } else {
        foreground::run()
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(stage) => {
            eprintln!("layerfs-service: {stage}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("layerfs-service requires Windows");
    ExitCode::FAILURE
}
