//! WinFsp file mutations over the descriptor acquired by Open or Create.
//! Each window composes its synchronous result from the deciding owner job.
use crate::{
    attributes::file_info,
    data::ReadError,
    ffi::{
        FSP_FSCTL_FILE_INFO, NTSTATUS, STATUS_ACCESS_DENIED, STATUS_CANCELLED,
        STATUS_FILE_IS_A_DIRECTORY, STATUS_INVALID_PARAMETER, STATUS_IO_DEVICE_ERROR,
        STATUS_NOT_SUPPORTED,
    },
    handles::{Descriptor, Handle, OpenFailure},
    services::Context,
};
use layerfs_overlay::WRITE_WINDOW;
use layerfs_vfs::requests::{
    write as write_op, Declined, KernelMutation, MutationFailure, MutationInput, MutationRequest,
};
use layerfs_vfs::Refusal;
use std::{sync::Arc, time::SystemTime};

const STATUS_DISK_FULL: NTSTATUS = 0xC000007Fu32 as i32;
const STATUS_SHARING_VIOLATION: NTSTATUS = 0xC0000043u32 as i32;
const STATUS_OBJECT_NAME_COLLISION: NTSTATUS = 0xC0000035u32 as i32;
const STATUS_FILE_TOO_LARGE: NTSTATUS = 0xC0000904u32 as i32;
const STATUS_NAME_TOO_LONG: NTSTATUS = 0xC0000106u32 as i32;

pub(crate) fn declined(reason: Declined) -> NTSTATUS {
    match reason {
        Declined::NoSpace => STATUS_DISK_FULL,
        Declined::Contended => STATUS_SHARING_VIOLATION,
        Declined::TargetTooLong => STATUS_NAME_TOO_LONG,
        Declined::Refused(Refusal::Exists) => STATUS_OBJECT_NAME_COLLISION,
        Declined::Refused(Refusal::TooLarge) => STATUS_FILE_TOO_LARGE,
        Declined::Refused(reason) => ReadError::Refused(reason).status(),
    }
}

/// Only a definitively unattempted request can be relinquished. A failed
/// release still owns the ticket and must stop admission on the original mount.
pub(crate) fn failure(context: &Context, failure: MutationFailure) -> NTSTATUS {
    let cancelled = failure.fenced();
    match failure.relinquish() {
        Ok(()) if cancelled => STATUS_CANCELLED,
        Ok(()) => STATUS_IO_DEVICE_ERROR,
        Err(original) => {
            context.retain(OpenFailure::unowned(ReadError::Request(Box::new(original))));
            STATUS_IO_DEVICE_ERROR
        }
    }
}

fn writable(context: &Context, handle: &Handle, append: bool) -> Result<u64, NTSTATUS> {
    if !handle.belongs(context) || !Arc::ptr_eq(&handle.retained, &context.retained) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !context.serving() {
        return Err(STATUS_CANCELLED);
    }
    let id = match handle.descriptor() {
        Descriptor::File(id) => id,
        Descriptor::Directory(_) => return Err(STATUS_FILE_IS_A_DIRECTORY),
        Descriptor::Metadata => return Err(STATUS_ACCESS_DENIED),
    };
    if !context.writable() || !handle.writable() || (handle.append_only() && !append) {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(id)
}

fn current(context: &Context, handle: &Handle) -> Result<FSP_FSCTL_FILE_INFO, NTSTATUS> {
    handle
        .stat(context)
        .and_then(|stat| file_info(&stat))
        .map_err(|error| error.callback_status(context))
}

/// Preserve a definite refusal separately from failures with uncertain custody.
/// Only the former may end a multi-window write with an acknowledged prefix.
fn mutate<T>(
    context: &Context,
    handle: &Handle,
    id: u64,
    input: MutationInput,
    compose: impl FnOnce(FSP_FSCTL_FILE_INFO) -> T,
) -> Result<Result<T, Declined>, NTSTATUS> {
    let services = context
        .acquire()
        .map_err(|error| ReadError::Request(error).status())?;
    let request = MutationRequest {
        mount: context.mount,
        request: context.next_request().map_err(|_| STATUS_IO_DEVICE_ERROR)?,
        protected: handle.serial(),
        handle: Some(id),
        input,
        open: None,
        now: write_op::time(SystemTime::now()).ok_or(STATUS_IO_DEVICE_ERROR)?,
    };
    let _change = context.view.changing();
    let mutation =
        KernelMutation::perform(services, request).map_err(|error| failure(context, error))?;
    let reply = match mutation.value() {
        Err(reason) => Err(reason),
        Ok(published) => {
            let info = published
                .stat
                .as_ref()
                .filter(|stat| stat.serial == handle.serial())
                .ok_or(ReadError::Invalid(
                    "missing or foreign file mutation result",
                ))
                .and_then(file_info);
            match info {
                Ok(info) => Ok(compose(info)),
                Err(error) => return Err(failure(context, mutation.retain(Box::new(error)))),
            }
        }
    };
    mutation
        .replied()
        .map_err(|error| failure(context, error))?;
    Ok(reply)
}

/// Offset writes can publish several windows. Append determines EOF and
/// publishes in one owner job, reporting a short write for a larger buffer.
pub fn write(
    context: &Context,
    handle: &Handle,
    offset: u64,
    data: &[u8],
    to_end: bool,
    constrained: bool,
) -> Result<(u32, FSP_FSCTL_FILE_INFO), NTSTATUS> {
    let id = writable(context, handle, to_end)?;
    let length = u32::try_from(data.len()).map_err(|_| STATUS_INVALID_PARAMETER)?;
    if to_end && offset != u64::MAX {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !to_end && offset > i64::MAX as u64 - u64::from(length) {
        return Err(STATUS_FILE_TOO_LARGE);
    }
    if data.is_empty() || (to_end && constrained) {
        return Ok((0, current(context, handle)?));
    }
    if to_end {
        let bytes = &data[..data.len().min(WRITE_WINDOW)];
        let input = write_op::write(layerfs_vfs::Position::End, bytes, false).map_err(declined)?;
        return mutate(context, handle, id, input, |info| {
            (bytes.len() as u32, info)
        })?
        .map_err(declined);
    }

    let mut written = 0;
    let mut last = None;
    for bytes in data.chunks(WRITE_WINDOW) {
        let at = offset + u64::from(written);
        // The mapped-store operation clips against EOF inside the deciding job.
        let input =
            write_op::write(layerfs_vfs::Position::At(at), bytes, constrained).map_err(declined)?;
        let result = mutate(context, handle, id, input, |info| {
            let count = if constrained {
                info.FileSize.saturating_sub(at).min(bytes.len() as u64) as u32
            } else {
                bytes.len() as u32
            };
            (written + count, info)
        })?;
        match result {
            Ok((total, info)) => {
                last = Some((total, info));
                if total - written < bytes.len() as u32 {
                    break;
                }
                written = total;
            }
            Err(reason) => return last.ok_or_else(|| declined(reason)),
        }
    }
    last.ok_or(STATUS_INVALID_PARAMETER)
}

pub fn set_file_size(
    context: &Context,
    handle: &Handle,
    size: u64,
    allocation: bool,
) -> Result<FSP_FSCTL_FILE_INFO, NTSTATUS> {
    let id = writable(context, handle, false)?;
    if size > i64::MAX as u64 {
        return Err(STATUS_FILE_TOO_LARGE);
    }
    if allocation && size != 0 {
        // Allocation is derived from EOF. Do not reserve space, or turn a
        // stale size observation into a later extension of a truncated file.
        let info = current(context, handle)?;
        return if size == info.AllocationSize {
            Ok(info)
        } else {
            Err(STATUS_NOT_SUPPORTED)
        };
    }
    let input = MutationInput::Attributes {
        size: Some(size),
        mode: None,
        mtime: None,
    };
    mutate(context, handle, id, input, |info| info)?.map_err(declined)
}

/// NORMAL and ARCHIVE carry no additional portable metadata. Merging or
/// replacing either on a writable regular file has the same projection.
pub fn overwrite(
    context: &Context,
    handle: &Handle,
    attributes: u32,
    _replace: bool,
    allocation: u64,
) -> Result<FSP_FSCTL_FILE_INFO, NTSTATUS> {
    if attributes & !(0x80 | 0x20) != 0 || allocation != 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    set_file_size(context, handle, 0, false)
}

/// A completed write already owns a Workspace publication. There is no
/// pending WinFsp buffer, Commit, checkpoint or durability promise here.
pub fn flush(
    context: &Context,
    handle: Option<&Handle>,
) -> Result<Option<FSP_FSCTL_FILE_INFO>, NTSTATUS> {
    let _visit = context.admission.enter().map_err(|_| STATUS_CANCELLED)?;
    if !context.serving() {
        return Err(STATUS_CANCELLED);
    }
    handle.map(|file| current(context, file)).transpose()
}
