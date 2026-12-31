//! WinFsp resumes after a name, in the Workspace's byte order. One callback
//! returns at most one nonempty engine window. It hands out neither numeric
//! cookies nor lookup references, so a read-only visit needs no publication.
use crate::{
    attributes,
    data::ReadError,
    ffi::*,
    handles::{Descriptor, Handle},
    services::{block_on, Context},
};
use layerfs_content::filesystem::PathName;
use layerfs_vfs::{
    ports::mount::{RequestServices, ServiceError},
    requests::{DirectoryStep, DirectoryStream, KernelRead},
};
use layerfs_vfs::{KernelReadOperation, ViewStat};
use std::{mem::offset_of, sync::Arc};

pub const ENTRY_SIZE: usize = offset_of!(FSP_FSCTL_DIR_INFO, FileNameBuf);

/// A marker need not still exist. Seek strictly past it, including when its
/// entry has disappeared between two requests on the same open descriptor.
pub fn read(
    context: &Context,
    handle: &Handle,
    marker: Option<&str>,
    length: u32,
) -> Result<Vec<u8>, NTSTATUS> {
    if !handle.belongs(context) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let Descriptor::Directory(id) = handle.descriptor() else {
        return Err(STATUS_NOT_A_DIRECTORY);
    };
    let serial = handle.serial();
    let root = serial == context.mount.root_serial();
    let (offset, after) = match marker {
        None => (if root { 2 } else { 0 }, None),
        Some(".") => (if root { 2 } else { 1 }, None),
        Some("..") => (2, None),
        Some(name) => {
            component(name.as_bytes()).ok_or(STATUS_INVALID_PARAMETER)?;
            (2, Some(name.as_bytes().to_vec()))
        }
    };
    let services = context.acquire().map_err(request_status)?;
    let mut output = DirectoryBuffer {
        bytes: Vec::new(),
        limit: length as usize,
    };
    // A local directory row is optional for inherited names. Resolve each
    // dot against the serial from this open and its parent observation.
    // The shared directory reader also intersects cold inherited entries
    // with the live overlay before their attributes reach the caller.
    let stream = block_on(DirectoryStream::prepare(
        services.clone(),
        context.mount,
        context.next_request().map_err(request_status)?,
        serial,
        id,
        layerfs_overlay::KernelDirectoryRead {
            offset,
            after,
            attributes: true,
            names: layerfs_overlay::PAGE_ROWS,
        },
    ))
    .map_err(|failure| request_status(failure.reason))?;
    for (name, serial, _) in stream.dots() {
        if !output.push(name, || {
            let stat = dot_stat(context, services.clone(), serial)
                .map_err(|e| e.callback_status(context))?;
            info(Some(&stat))
        })? {
            return Ok(output.bytes);
        }
    }
    let DirectoryStep::Batch(mut batch) =
        block_on(stream.next()).map_err(|failure| request_status(failure.reason))?
    else {
        return output.finish();
    };
    let count = batch.entries().count();
    if batch.needs_attributes() {
        block_on(batch.refresh_attributes(count)).map_err(request_status)?;
    }
    for (entry, _) in batch.entries() {
        let name = component(&entry.name).ok_or(STATUS_NOT_SUPPORTED)?;
        if !output.push(name.as_str(), || info(entry.stat.as_ref()))? {
            return Ok(output.bytes);
        }
    }
    if batch.at_end(count) {
        output.finish()
    } else {
        Ok(output.bytes)
    }
}

fn request_status(error: ServiceError) -> NTSTATUS {
    ReadError::Request(error).status()
}

pub(crate) fn component(bytes: &[u8]) -> Option<PathName> {
    let name = PathName::from_bytes(bytes).ok()?;
    // An alternate stream or wildcard must never appear as an ordinary file.
    if name.as_str().contains([':', '*', '?', '"', '<', '>', '|']) || bytes.iter().any(|&b| b < 32)
    {
        return None;
    }
    Some(name)
}

fn dot_stat(
    context: &Context,
    services: Arc<dyn RequestServices>,
    serial: u64,
) -> Result<ViewStat, ReadError> {
    let answer = KernelRead::prepare(
        services,
        context.mount,
        context.next_request().map_err(ReadError::Request)?,
        serial,
        None,
        KernelReadOperation::Getattr { serial },
    )
    .map_err(|e| ReadError::Visit(Box::new(e)))?;
    let stat = answer
        .value()
        .map(|value| value.stat.clone())
        .map_err(ReadError::Refused);
    answer
        .dispose()
        .map_err(|e| ReadError::Visit(Box::new(e)))?;
    stat
}

fn info(stat: Option<&ViewStat>) -> Result<FSP_FSCTL_FILE_INFO, NTSTATUS> {
    attributes::file_info(stat.ok_or(STATUS_IO_DEVICE_ERROR)?).map_err(|e| e.status())
}

/// Stage complete records before copying to foreign memory. The caller's
/// length is only a limit, never an allocation request.
struct DirectoryBuffer {
    bytes: Vec<u8>,
    limit: usize,
}

impl DirectoryBuffer {
    /// FspFileSystemAddDirInfo counts eight-byte alignment in the transfer,
    /// but Size counts only the header and the unterminated UTF-16 name.
    fn push(
        &mut self,
        name: &str,
        facts: impl FnOnce() -> Result<FSP_FSCTL_FILE_INFO, NTSTATUS>,
    ) -> Result<bool, NTSTATUS> {
        let size = ENTRY_SIZE + name.encode_utf16().count() * 2;
        let aligned = size.next_multiple_of(8);
        let start = self.bytes.len();
        if aligned > self.limit - start {
            return if start == 0 {
                Err(STATUS_BUFFER_TOO_SMALL)
            } else {
                Ok(false)
            };
        }
        let file = facts()?;
        self.bytes.resize(start + aligned, 0);
        let row = &mut self.bytes[start..];
        row[..2].copy_from_slice(&(size as u16).to_le_bytes());
        // Write the fields, never Rust struct padding. Position stays zero
        // because DirectoryMarkerAsNextOffset is disabled.
        let fields = &mut row[offset_of!(FSP_FSCTL_DIR_INFO, FileInfo)..];
        macro_rules! field {
            ($field:ident) => {{
                let offset = offset_of!(FSP_FSCTL_FILE_INFO, $field);
                let bytes = file.$field.to_le_bytes();
                fields[offset..offset + bytes.len()].copy_from_slice(&bytes);
            }};
        }
        field!(FileAttributes);
        field!(ReparseTag);
        field!(AllocationSize);
        field!(FileSize);
        field!(CreationTime);
        field!(LastAccessTime);
        field!(LastWriteTime);
        field!(ChangeTime);
        field!(IndexNumber);
        field!(HardLinks);
        field!(EaSize);
        for (pair, unit) in row[ENTRY_SIZE..size]
            .chunks_exact_mut(2)
            .zip(name.encode_utf16())
        {
            pair.copy_from_slice(&unit.to_le_bytes());
        }
        Ok(true)
    }

    /// A null AddDirInfo writes a two-byte zero Size without alignment. If
    /// only the last row fit, the next name marker will return this EOF.
    fn finish(mut self) -> Result<Vec<u8>, NTSTATUS> {
        if self.limit - self.bytes.len() >= 2 {
            self.bytes.extend_from_slice(&[0, 0]);
        } else if self.bytes.is_empty() {
            return Err(STATUS_BUFFER_TOO_SMALL);
        }
        Ok(self.bytes)
    }
}
