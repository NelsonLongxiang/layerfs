//! Foreground Windows entry. One local controller owns both pipes. Neither
//! a network listener nor a service installed with the Service Control Manager.
#![forbid(unsafe_code)]
use std::process::ExitCode;

#[cfg(windows)]
mod foreground;

#[cfg(windows)]
fn main() -> ExitCode {
    match foreground::run() {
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
