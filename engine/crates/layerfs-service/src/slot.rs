//! Reserve a candidate before launching the dispatcher. The same Home can
//! have many independent callers, including callers still starting their
//! service. An empty per-letter guard is not itself a reservation. Windows
//! releases the exclusive handle when the owning process exits.
use layerfs_daemon::windows::candidates;
use layerfs_os::windows_store::{Directory, Record};
use layerfs_protocol::{daemon::winfsp::Setup, sdk::hex};
use std::{ffi::OsStr, fs::File, io, path::Path};

pub(crate) fn reserve(runtime: &Path, setup: &Setup) -> io::Result<(u8, Record)> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let id = runtime.parent().ok_or_else(invalid)?;
    let home = id.parent().ok_or_else(invalid)?;
    if runtime.file_name() != Some(OsStr::new("runtime"))
        || id.file_name() != Some(OsStr::new(&hex(setup.workspace.as_slice())))
        || home.file_name() != Some(OsStr::new("windows-winfsp"))
    {
        return Err(invalid());
    }
    let _pin = Directory::check(home)?;
    for letter in candidates()? {
        let path = home.join(format!("drive-{}.lock", char::from(letter)));
        // Check each distinct name at most once, without truncating or
        // deleting anything. Only a sharing violation means another holder.
        if !path.try_exists()? {
            match File::create_new(&path) {
                Ok(_) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) if e.raw_os_error() == Some(32) => continue,
                Err(e) => return Err(e),
            }
        }
        match Record::exclusive_guard(&path) {
            Ok((guard, _)) => return Ok((letter, guard)),
            Err(e) if e.raw_os_error() == Some(32) => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AddrInUse.into())
}
