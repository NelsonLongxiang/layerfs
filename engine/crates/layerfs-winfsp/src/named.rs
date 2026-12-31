//! Named operations and the single engine publication behind WinFsp Create.
use crate::{
    attributes,
    data::ReadError,
    ffi::*,
    handles::{Custody, Descriptor, Handle, OpenFailure},
    opening::{self, Access},
    services::Context,
    write,
};
use layerfs_content::object::inode_leaf::InodeKind;
use layerfs_vfs::requests::{
    create as create_op, write as write_op, KernelMutation, MutationInput, MutationRequest,
    Published,
};
use layerfs_vfs::{Refusal, ViewStat};
use std::sync::Arc;

fn release_parent(context: &Context, mut custody: Custody, status: NTSTATUS) -> NTSTATUS {
    match custody.release() {
        Ok(()) => status,
        Err(error) => {
            context.retain(Arc::new(OpenFailure {
                cause: ReadError::Request(error),
                cleanup: None,
                custody: Some(custody),
            }));
            STATUS_IO_DEVICE_ERROR
        }
    }
}

/// A directory publication hands out one lookup, just like a file. It has
/// no open descriptor. Use that exact lookup for Opendir, keeping the
/// publication receipt until the callback has composed the entire reply.
fn compose_create(
    context: &Context,
    custody: &mut Custody,
    published: &Published,
    directory: bool,
) -> Result<(ViewStat, FSP_FSCTL_FILE_INFO), ReadError> {
    let created = published
        .stat
        .as_ref()
        .filter(|_| published.changed)
        .ok_or(ReadError::Invalid("missing Create publication"))?;
    custody.serial = created.serial;
    custody.lookups.push(created.serial);
    let stat = if directory {
        if created.kind != InodeKind::Directory || published.file.is_some() {
            return Err(ReadError::Invalid("invalid Mkdir result"));
        }
        let (stat, descriptor) = opening::opendir(context, custody)?;
        custody.descriptor = Some(descriptor);
        if stat.serial != created.serial || stat.kind != InodeKind::Directory {
            return Err(ReadError::Invalid("foreign Mkdir descriptor"));
        }
        stat
    } else {
        let file = published
            .file
            .filter(|file| {
                file.serial() == created.serial && created.kind == InodeKind::RegularFile
            })
            .ok_or(ReadError::Invalid("invalid Create descriptor"))?;
        custody.descriptor = Some(Descriptor::File(file.owner_id()));
        created.clone()
    };
    let info = attributes::file_info(&stat)?;
    Ok((stat, info))
}

/// Publish one Create or Mkdir. Carry every parent lookup through Close.
pub(crate) fn create_open(
    context: &Context,
    path: &str,
    options: u32,
    granted: u32,
    attributes: u32,
    allocation: u64,
) -> Result<(Handle, FSP_FSCTL_FILE_INFO, KernelMutation), NTSTATUS> {
    let directory = options & 1 != 0; // FILE_DIRECTORY_FILE
    let allowed_attributes = if directory {
        0x10 | 0x20 | 0x80
    } else {
        0x20 | 0x80
    };
    if !context.writable() || attributes & !allowed_attributes != 0 || allocation != 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let access =
        Access::checked(context, options, granted).map_err(|r| ReadError::Refused(r).status())?;
    let checked = opening::parse(path).map_err(|e| e.status())?;
    let (parent, name) = checked.split_last().ok_or(STATUS_INVALID_PARAMETER)?;
    // A name created on this volume must be representable on enumeration.
    crate::directory::component(name.as_str().as_bytes()).ok_or(STATUS_NOT_SUPPORTED)?;
    let now = write_op::time(std::time::SystemTime::now()).ok_or(STATUS_INVALID_PARAMETER)?;
    let request = context.next_request().map_err(|_| STATUS_IO_DEVICE_ERROR)?;
    let (mut custody, stat) = opening::walk(context, &parent).map_err(|e| e.status())?;
    if stat.kind != InodeKind::Directory || stat.metadata.mode & 0o222 == 0 {
        let refusal = if stat.kind != InodeKind::Directory {
            Refusal::NotDirectory
        } else {
            Refusal::NotPermitted
        };
        return Err(opening::abort(context, custody, ReadError::Refused(refusal)).status());
    }
    let request = MutationRequest {
        mount: context.mount,
        request,
        protected: custody.serial,
        handle: None,
        input: MutationInput::Named(if directory {
            create_op::mkdir(custody.serial, name, 0o755)
        } else {
            create_op::create(custody.serial, name, 0o644)
        }),
        open: (!directory).then_some(access.writable),
        now,
    };
    if let Err(status) = context.before_change() {
        return Err(release_parent(context, custody, status));
    }
    let _change = context.view.changing();
    let mutation = match KernelMutation::perform(custody.services.clone(), request) {
        Ok(m) => m,
        Err(error) => {
            let status = write::failure(context, error);
            return Err(release_parent(context, custody, status));
        }
    };
    let value = match mutation.value() {
        Ok(value) => value,
        Err(reason) => {
            let status = match mutation.replied() {
                Ok(()) => write::declined(reason),
                Err(error) => write::failure(context, error),
            };
            return Err(release_parent(context, custody, status));
        }
    };
    let (stat, info) = match compose_create(context, &mut custody, &value, directory) {
        Ok(result) => result,
        Err(error) => {
            // Mkdir may have succeeded even when Opendir did not. Preserve
            // its ticket and every known reference with the original error.
            // Do not unlink, look the path up again, or replay the creation.
            let failure = mutation.retain(Box::new(error));
            context.retain(Arc::new(OpenFailure {
                cause: ReadError::Request(Box::new(failure)),
                cleanup: None,
                custody: Some(custody),
            }));
            return Err(STATUS_IO_DEVICE_ERROR);
        }
    };
    Ok((
        Handle {
            generation: None,
            read: None,
            custody: Some(custody),
            stat,
            access,
            retained: context.retained.clone(),
        },
        info,
        mutation,
    ))
}
