//! Windows x64 WinFsp disk adapter over the common VFS ports.
#![cfg(all(windows, feature = "winfsp"))]
#![deny(unsafe_code)]

mod admission;
mod attributes;
#[allow(unsafe_code)]
mod callbacks;
mod data;
mod directory;
#[allow(unsafe_code)]
pub mod drive;
#[allow(unsafe_code)]
pub mod ffi;
mod handles;
mod mapped_reads;
#[allow(unsafe_code)]
pub mod mount;
mod named;
mod namespace;
mod opening;
pub mod services;
mod write;
pub use mount::{logical_drives, Mounted};
