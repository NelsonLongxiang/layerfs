//! WinFsp names are checked at the owner, in the job that can change them.
//! SetDelete tests a removal. Only Cleanup with FspCleanupDelete removes it.
use crate::{
    data::ReadError,
    directory,
    ffi::{
        NTSTATUS, STATUS_ACCESS_DENIED, STATUS_CANCELLED, STATUS_INVALID_PARAMETER,
        STATUS_IO_DEVICE_ERROR, STATUS_NOT_A_DIRECTORY, STATUS_NOT_SUPPORTED,
    },
    handles::{Custody, Descriptor, Handle, OpenFailure},
    opening,
    services::Context,
    write,
};
use layerfs_content::{
    filesystem::{LogicalPath, PathName},
    object::inode_leaf::InodeKind,
};
use layerfs_vfs::requests::{
    remove, write as write_op, Declined, KernelMutation, MutationInput, MutationRequest,
};
use layerfs_vfs::{Operation, Refusal};
use std::{sync::Arc, time::SystemTime};

const STATUS_DIRECTORY_NOT_EMPTY: NTSTATUS = 0xC0000101u32 as i32;

fn authorize(context: &Context, handle: &Handle, cleanup: bool) -> Result<(), NTSTATUS> {
    if !handle.belongs(context) || !Arc::ptr_eq(&handle.retained, &context.retained) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !context.serving() {
        return Err(STATUS_CANCELLED);
    }
    if !context.writable()
        || handle.serial() == context.mount.root_serial()
        || (!cleanup && !handle.deletable())
    {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(())
}

fn release<T>(
    context: &Context,
    mut custody: Custody,
    result: Result<T, NTSTATUS>,
) -> Result<T, NTSTATUS> {
    if let Err(error) = custody.release() {
        context.retain(Arc::new(OpenFailure {
            cause: ReadError::Request(error),
            cleanup: None,
            custody: Some(custody),
        }));
        return Err(STATUS_IO_DEVICE_ERROR);
    }
    result
}

/// Keep the parent lookup (including its kernel ancestry) through the decision.
fn with_parent(
    context: &Context,
    path: &LogicalPath,
    apply: impl FnOnce(&Custody, PathName) -> Result<(), NTSTATUS>,
) -> Result<(), NTSTATUS> {
    let (parent, name) = path.split_last().ok_or(STATUS_ACCESS_DENIED)?;
    directory::component(name.as_bytes()).ok_or(STATUS_NOT_SUPPORTED)?;
    let (custody, stat) = opening::walk(context, &parent).map_err(|e| e.status())?;
    let result = if stat.kind != InodeKind::Directory {
        Err(STATUS_NOT_A_DIRECTORY)
    } else if stat.metadata.mode & 0o222 == 0 {
        Err(STATUS_ACCESS_DENIED)
    } else {
        apply(&custody, name)
    };
    release(context, custody, result)
}

fn guarded(
    context: &Context,
    handle: &Handle,
    parent: &Custody,
    operation: Operation,
    replacement: Option<u64>,
    check_only: bool,
) -> Result<(), NTSTATUS> {
    let request = MutationRequest {
        mount: context.mount,
        request: context.next_request().map_err(|_| STATUS_IO_DEVICE_ERROR)?,
        protected: parent.serial,
        handle: None,
        input: MutationInput::Guarded {
            operation,
            expected: handle.serial(),
            replacement,
            check_only,
        },
        open: None,
        now: write_op::time(SystemTime::now()).ok_or(STATUS_IO_DEVICE_ERROR)?,
    };
    if !check_only {
        context.before_change()?;
    }
    let _change = context.view.changing();
    let mutation = KernelMutation::perform(parent.services.clone(), request)
        .map_err(|error| write::failure(context, error))?;
    let reply = mutation.value().map(|_| ()).map_err(|reason| match reason {
        Declined::Refused(Refusal::NotEmpty) => STATUS_DIRECTORY_NOT_EMPTY,
        reason => write::declined(reason),
    });
    mutation
        .replied()
        .map_err(|error| write::failure(context, error))?;
    reply
}

/// The driver arbitrates sharing. A replacement still needs a writable
/// ordinary file, and the deciding job must detach that exact serial.
fn replacement(context: &Context, path: &LogicalPath) -> Result<Option<u64>, NTSTATUS> {
    let (custody, stat) = match opening::walk(context, path) {
        Ok(value) => value,
        Err(error)
            if matches!(error.cause, ReadError::Refused(Refusal::Missing))
                && error.cleanup.is_none() =>
        {
            return Ok(None)
        }
        Err(error) => return Err(error.status()),
    };
    let result = if stat.kind == InodeKind::RegularFile && stat.metadata.mode & 0o222 != 0 {
        Ok(Some(stat.serial))
    } else {
        Err(STATUS_ACCESS_DENIED)
    };
    release(context, custody, result)
}

pub(crate) fn rename(
    context: &Context,
    handle: &Handle,
    from: &str,
    to: &str,
    replace: bool,
) -> Result<(), NTSTATUS> {
    authorize(context, handle, false)?;
    let from = opening::parse(from).map_err(|e| e.status())?;
    let to = opening::parse(to).map_err(|e| e.status())?;
    with_parent(context, &from, |source, name| {
        with_parent(context, &to, |destination, new_name| {
            let approved = if replace
                && matches!(
                    handle.descriptor(),
                    Descriptor::File(_) | Descriptor::Metadata
                ) {
                replacement(context, &to)?
            } else {
                None
            };
            let operation = Operation::Rename {
                parent: source.serial,
                name,
                new_parent: destination.serial,
                new_name,
                replace: approved.is_some(),
                destination_path: None,
            };
            guarded(context, handle, source, operation, approved, false)
        })
    })
}

fn remove_name(
    context: &Context,
    handle: &Handle,
    name: &str,
    check_only: bool,
) -> Result<(), NTSTATUS> {
    let path = opening::parse(name).map_err(|e| e.status())?;
    with_parent(context, &path, |parent, name| {
        let operation = match handle.descriptor() {
            Descriptor::Directory(_) => remove::rmdir(parent.serial, name),
            Descriptor::Metadata | Descriptor::File(_)
                if handle.initial_stat().metadata.mode & 0o222 != 0 =>
            {
                remove::unlink(parent.serial, name)
            }
            Descriptor::Metadata | Descriptor::File(_) => return Err(STATUS_ACCESS_DENIED),
        };
        guarded(context, handle, parent, operation, None, check_only)
    })
}

/// WinFsp owns the pending flag and may cancel it or request it again.
pub(crate) fn set_delete(
    context: &Context,
    handle: &Handle,
    name: &str,
    delete: bool,
) -> Result<(), NTSTATUS> {
    authorize(context, handle, false)?;
    if delete {
        remove_name(context, handle, name, true)?;
    }
    Ok(())
}

/// With POSIX unlink disabled the last cleanup may use a different open
/// descriptor. The driver's delete flag is authoritative. The name must
/// still identify this descriptor's inode in the removal job.
pub(crate) fn cleanup_delete(
    context: &Context,
    handle: &Handle,
    name: &str,
) -> Result<(), NTSTATUS> {
    authorize(context, handle, true)?;
    remove_name(context, handle, name, false)
}
