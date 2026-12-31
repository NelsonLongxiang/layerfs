//! Portable metadata to WinFsp fields, with checked size/time representability.
use crate::{data::ReadError, ffi::FSP_FSCTL_FILE_INFO};
use layerfs_content::object::inode_leaf::InodeKind;
use layerfs_vfs::{Refusal, ViewStat};
pub fn file_info(stat: &ViewStat) -> Result<FSP_FSCTL_FILE_INFO, ReadError> {
    let invalid = || ReadError::Refused(Refusal::Unsupported);
    stat.metadata.validate(stat.kind).map_err(|_| invalid())?;
    let attributes = match stat.kind {
        InodeKind::RegularFile => 0x80,
        InodeKind::Directory => 0x10,
        InodeKind::Symlink => return Err(invalid()),
    };
    let bytes = if stat.kind == InodeKind::Directory {
        0
    } else {
        stat.logical_len
    };
    let allocated = bytes.checked_add(511).ok_or_else(invalid)? / 512 * 512;
    let time = (i128::from(stat.metadata.mtime_seconds) + 11_644_473_600) * 10_000_000
        + i128::from(stat.metadata.mtime_nanoseconds / 100);
    let modified = u64::try_from(time).map_err(|_| invalid())?;
    // WinFsp public header: HardLinks is unimplemented and must stay zero.
    Ok(FSP_FSCTL_FILE_INFO {
        FileAttributes: if stat.metadata.mode & 0o222 == 0 {
            if attributes == 0x80 {
                1
            } else {
                attributes | 1
            }
        } else {
            attributes
        },
        AllocationSize: allocated,
        FileSize: bytes,
        LastWriteTime: modified,
        ChangeTime: modified,
        IndexNumber: stat.serial,
        HardLinks: 0,
        ..Default::default()
    })
}
