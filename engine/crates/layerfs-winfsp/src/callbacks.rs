//! WinFsp callbacks for a host-selected read-only or writable Workspace.
//! Successful Open and Create callbacks transfer their custody to Close.
use crate::ffi::*;
use crate::services::Context;
use std::os::raw::c_void;

/// Reads the context a mounted file system carries.
unsafe fn context<'a>(fs: *mut FSP_FILE_SYSTEM) -> Option<&'a Context> {
    // SAFETY: WinFsp owns fs through callback return; mount owns UserContext
    // until dispatcher stop/delete. The library object is not the Context.
    if fs.is_null() {
        return None;
    }
    // Read only this immutable pointer. Other library fields can change
    // concurrently while a dispatcher callback is running.
    unsafe { (*fs).UserContext.cast::<Context>().as_ref() }
}

/// Same declared capacity as LayerFS FUSE statfs and NFS FSSTAT.
/// This is never used for admission or physical free-space accounting.
///
/// # Safety
/// A non-null output must point to writable volume information.
pub unsafe extern "C" fn get_volume_info(
    _fs: *mut FSP_FILE_SYSTEM,
    info: *mut FSP_FSCTL_VOLUME_INFO,
) -> NTSTATUS {
    const DECLARED_BYTES: u64 = (1 << 30) * 4096;
    if info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    unsafe {
        *info = FSP_FSCTL_VOLUME_INFO {
            TotalSize: DECLARED_BYTES,
            FreeSize: DECLARED_BYTES,
            ..Default::default()
        };
    }
    STATUS_SUCCESS
}

/// Resolve the same read-only attributes as Open. WinFsp permits each output
/// to be null. This volume supplies no security descriptor bytes.
///
/// # Safety
/// Use a live WinFsp context, a terminated UTF-16 name and separate
/// writable storage for the requested outputs.
pub unsafe extern "C" fn get_security_by_name(
    fs: *mut FSP_FILE_SYSTEM,
    file_name: *mut u16,
    attributes: *mut u32,
    _security: *mut c_void,
    security_size: *mut usize,
) -> NTSTATUS {
    if file_name.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(context) = (unsafe { context(fs) }) else {
        return STATUS_INVALID_PARAMETER;
    };
    let name = match unsafe { checked_path(file_name) } {
        Ok(name) => name,
        Err(status) => return status,
    };
    if name.contains(':') {
        return STATUS_NOT_SUPPORTED;
    }
    let stat = match crate::opening::resolve_stat(context, &name) {
        Ok(stat) => stat,
        Err(error) => return error.status(),
    };
    let info = match crate::attributes::file_info(&stat) {
        Ok(info) => info,
        Err(error) => return error.status(),
    };
    // SAFETY: WinFsp supplies writable storage for each non-null output.
    // Publish only after lookup disposal and metadata conversion succeeded.
    if !attributes.is_null() {
        unsafe { attributes.write(info.FileAttributes) };
    }
    if !security_size.is_null() {
        unsafe { security_size.write(0) };
    }
    STATUS_SUCCESS
}

/// Opens a real inode with its lookup references and any required descriptor.
///
/// # Safety
/// The context and terminated name must remain valid through return.
/// The two output slots must be writable and disjoint.
pub unsafe extern "C" fn open(
    fs: *mut FSP_FILE_SYSTEM,
    file_name: *mut u16,
    _create_flags: u32,
    _granted_access: u32,
    file_context: *mut *mut c_void,
    file_info: *mut FSP_FSCTL_FILE_INFO,
) -> NTSTATUS {
    if file_name.is_null() || file_context.is_null() || file_info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    unsafe { *file_context = std::ptr::null_mut() };
    let Some(context) = (unsafe { context(fs) }) else {
        return STATUS_NOT_IMPLEMENTED;
    };
    let name = match unsafe { checked_path(file_name) } {
        Ok(name) => name,
        Err(status) => return status,
    };
    // WinFsp forwards the full NtCreateFile CreateOptions word, including
    // the disposition byte (FILE_OPEN = 1) in bits 24..31. The DLL already
    // selected Open; opening::open validates only the low option bits.
    // A volume-space query opens the volume root with a hint. It changes
    // neither the granted mask nor the option checks for a Create.
    const FILE_OPEN_FOR_FREE_SPACE_QUERY: u32 = 0x0080_0000;
    let options = _create_flags & 0x00ff_ffff & !FILE_OPEN_FOR_FREE_SPACE_QUERY;
    match crate::opening::open(context, &name, options, _granted_access) {
        Ok(handle) => {
            let info = match crate::attributes::file_info(handle.initial_stat()) {
                Ok(info) => info,
                Err(error) => {
                    let _closed = handle.close();
                    return error.status();
                }
            };
            unsafe {
                *file_info = info;
                *file_context = Box::into_raw(Box::new(handle)).cast();
            }
            STATUS_SUCCESS
        }
        Err(failure) => failure.status(),
    }
}

/// WinFsp applies the search pattern to our complete entries and resumes
/// using the name of the last one that the driver consumed.
///
/// # Safety
/// Supply a live directory descriptor and a terminated marker if present.
/// The count and the output buffer of the declared size must be disjoint.
pub unsafe extern "C" fn read_directory(
    fs: *mut FSP_FILE_SYSTEM,
    file: *mut c_void,
    _pattern: *mut u16,
    marker: *mut u16,
    buffer: *mut c_void,
    length: u32,
    bytes_transferred: *mut u32,
) -> NTSTATUS {
    if bytes_transferred.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    unsafe { *bytes_transferred = 0 };
    if length != 0 && buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(context) = (unsafe { context(fs) }) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(handle) = (unsafe { file.cast::<crate::handles::Handle>().as_ref() }) else {
        return STATUS_INVALID_PARAMETER;
    };
    let marker = if marker.is_null() {
        None
    } else {
        match unsafe { checked_path(marker) } {
            Ok(name) => Some(name),
            Err(status) => return status,
        }
    };
    match crate::directory::read(context, handle, marker.as_deref(), length) {
        Ok(entries) if entries.len() <= length as usize => {
            if !entries.is_empty() {
                // SAFETY: the complete records fit the declared output buffer.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        entries.as_ptr(),
                        buffer.cast::<u8>(),
                        entries.len(),
                    )
                };
            }
            unsafe { *bytes_transferred = entries.len() as u32 };
            STATUS_SUCCESS
        }
        Ok(_) => STATUS_IO_DEVICE_ERROR,
        Err(status) => status,
    }
}

/// Reads through the exact inode/descriptor returned by the acknowledged Open.
///
/// # Safety
/// Keep the descriptor live and the output range writable for the whole
/// callback. The transfer count must not overlap the data buffer.
pub unsafe extern "C" fn read(
    fs: *mut FSP_FILE_SYSTEM,
    file: *mut c_void,
    buffer: *mut c_void,
    offset: u64,
    length: u32,
    transferred: *mut u32,
) -> NTSTATUS {
    if transferred.is_null() || file.is_null() || (length != 0 && buffer.is_null()) {
        return STATUS_INVALID_PARAMETER;
    }
    unsafe { *transferred = 0 };
    let Some(context) = (unsafe { context(fs) }) else {
        return STATUS_NOT_IMPLEMENTED;
    };
    // SAFETY: WinFsp returns exactly the live Box-backed Handle created by Open.
    let handle = unsafe { &*file.cast::<crate::handles::Handle>() };
    if !handle.belongs(context) {
        return STATUS_INVALID_PARAMETER;
    }
    let descriptor = match handle.descriptor() {
        crate::handles::Descriptor::File(id) => id,
        crate::handles::Descriptor::Metadata => return STATUS_ACCESS_DENIED,
        crate::handles::Descriptor::Directory(_) => return STATUS_FILE_IS_A_DIRECTORY,
    };
    let result = crate::data::read_windows(
        context,
        handle.serial(),
        descriptor,
        offset,
        length as usize,
        |at, bytes| {
            // SAFETY: read_windows bounds the copy by Length and never calls it for
            // empty data; this foreign output need not be initialized Rust storage.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    buffer.cast::<u8>().add(at),
                    bytes.len(),
                );
            }
        },
    );
    match result {
        Ok(count) => {
            unsafe { *transferred = count as u32 };
            if count == 0 && length != 0 {
                STATUS_END_OF_FILE
            } else {
                STATUS_SUCCESS
            }
        }
        Err(error) => error.callback_status(context),
    }
}
/// WinFsp selects Overwrite on an existing file opened for replacement.
///
/// # Safety
/// Supply the live Open descriptor and a distinct writable info slot.
pub unsafe extern "C" fn overwrite(
    fs: *mut FSP_FILE_SYSTEM,
    file: *mut c_void,
    attributes: u32,
    replace_attributes: BOOLEAN,
    allocation: u64,
    info: *mut FSP_FSCTL_FILE_INFO,
) -> NTSTATUS {
    let Some(context) = (unsafe { context(fs) }) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !context.writable() {
        return STATUS_ACCESS_DENIED;
    }
    if file.is_null() || info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let handle = unsafe { &*file.cast::<crate::handles::Handle>() };
    match crate::write::overwrite(
        context,
        handle,
        attributes,
        replace_attributes != 0,
        allocation,
    ) {
        Ok(value) => {
            unsafe { *info = value };
            STATUS_SUCCESS
        }
        Err(status) => status,
    }
}

/// Only the admitted writable descriptor can change its Workspace file.
///
/// # Safety
/// Keep the descriptor live and provide readable input of the declared
/// length. The writable output slots must be separate from each other and the input.
pub unsafe extern "C" fn write(
    fs: *mut FSP_FILE_SYSTEM,
    file: *mut c_void,
    buffer: *mut c_void,
    offset: u64,
    length: u32,
    to_end: BOOLEAN,
    constrained: BOOLEAN,
    transferred: *mut u32,
    file_info: *mut FSP_FSCTL_FILE_INFO,
) -> NTSTATUS {
    if transferred.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    unsafe { *transferred = 0 };
    if file.is_null() || (length != 0 && buffer.is_null()) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(context) = (unsafe { context(fs) }) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !context.writable() {
        return STATUS_ACCESS_DENIED;
    }
    if file_info.is_null() || length as usize > isize::MAX as usize {
        return STATUS_INVALID_PARAMETER;
    }
    let handle = unsafe { &*file.cast::<crate::handles::Handle>() };
    // SAFETY: WinFsp owns the input through the synchronous callback. A
    // zero-length request may supply a null buffer.
    let data = if length == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), length as usize) }
    };
    match crate::write::write(context, handle, offset, data, to_end != 0, constrained != 0) {
        Ok((count, info)) => {
            unsafe {
                *file_info = info;
                *transferred = count;
            }
            STATUS_SUCCESS
        }
        Err(status) => status,
    }
}

/// Gets current metadata through this exact live descriptor.
///
/// # Safety
/// Keep the Open descriptor live and supply writable info storage.
pub unsafe extern "C" fn get_file_info(
    fs: *mut FSP_FILE_SYSTEM,
    file: *mut c_void,
    info: *mut FSP_FSCTL_FILE_INFO,
) -> NTSTATUS {
    if file.is_null() || info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(context) = (unsafe { context(fs) }) else {
        return STATUS_NOT_IMPLEMENTED;
    };
    let handle = unsafe { &*file.cast::<crate::handles::Handle>() };
    match handle
        .stat(context)
        .and_then(|stat| crate::attributes::file_info(&stat))
    {
        Ok(value) => {
            unsafe { *info = value };
            STATUS_SUCCESS
        }
        Err(error) => error.callback_status(context),
    }
}

/// Observe the published view. This never commits the Workspace or checkpoints the Store.
///
/// # Safety
/// A non-null descriptor must be live with its own writable info output.
pub unsafe extern "C" fn flush(
    fs: *mut FSP_FILE_SYSTEM,
    file: *mut c_void,
    file_info: *mut FSP_FSCTL_FILE_INFO,
) -> NTSTATUS {
    let Some(context) = (unsafe { context(fs) }) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !context.writable() {
        return STATUS_ACCESS_DENIED;
    }
    let handle = unsafe { file.cast::<crate::handles::Handle>().as_ref() };
    if handle.is_some() && file_info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    match crate::write::flush(context, handle) {
        Ok(Some(info)) => {
            unsafe { *file_info = info };
            STATUS_SUCCESS
        }
        Ok(None) => STATUS_SUCCESS,
        Err(status) => status,
    }
}

/// Change the logical EOF through the original open file.
///
/// # Safety
/// Supply a live file descriptor and a writable info output.
pub unsafe extern "C" fn set_file_size(
    fs: *mut FSP_FILE_SYSTEM,
    file: *mut c_void,
    new_size: u64,
    allocation: BOOLEAN,
    file_info: *mut FSP_FSCTL_FILE_INFO,
) -> NTSTATUS {
    let Some(context) = (unsafe { context(fs) }) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !context.writable() {
        return STATUS_ACCESS_DENIED;
    }
    if file.is_null() || file_info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let handle = unsafe { &*file.cast::<crate::handles::Handle>() };
    match crate::write::set_file_size(context, handle, new_size, allocation != 0) {
        Ok(info) => {
            unsafe { *file_info = info };
            STATUS_SUCCESS
        }
        Err(status) => status,
    }
}

/// # Safety
/// Pass the original file context and a terminated name from the driver.
pub unsafe extern "C" fn can_delete(
    fs: *mut FSP_FILE_SYSTEM,
    file: *mut c_void,
    name: *mut u16,
) -> NTSTATUS {
    // SAFETY: the two callbacks take the same live inputs.
    unsafe { set_delete(fs, file, name, 1) }
}

/// Validate the requested disposition. WinFsp owns the pending flag and
/// may clear it before the last Cleanup. Neither call removes a name.
///
/// # Safety
/// Supply a live file context and the current terminated name.
pub unsafe extern "C" fn set_delete(
    fs: *mut FSP_FILE_SYSTEM,
    file: *mut c_void,
    name: *mut u16,
    delete: BOOLEAN,
) -> NTSTATUS {
    let Some(context) = (unsafe { context(fs) }) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !context.writable() {
        return STATUS_ACCESS_DENIED;
    }
    let Some(handle) = (unsafe { file.cast::<crate::handles::Handle>().as_ref() }) else {
        return STATUS_INVALID_PARAMETER;
    };
    let name = match unsafe { checked_path(name) } {
        Ok(name) => name,
        Err(status) => return status,
    };
    crate::namespace::set_delete(context, handle, &name, delete != 0)
        .map_or_else(|status| status, |()| STATUS_SUCCESS)
}

/// With POSIX unlink disabled the final Cleanup carries the name and
/// delete disposition. It can be for a different open on the same node.
/// Close still owns the descriptor and lookups, including on failure.
///
/// # Safety
/// WinFsp keeps the mount, file context and any supplied name live.
pub unsafe extern "C" fn cleanup(
    fs: *mut FSP_FILE_SYSTEM,
    file: *mut c_void,
    name: *mut u16,
    flags: u32,
) {
    const FSP_CLEANUP_DELETE: u32 = 1;
    let Some(context) = (unsafe { context(fs) }) else {
        return;
    };
    // SAFETY: Cleanup borrows the context handed to WinFsp until Close.
    let handle = unsafe { file.cast::<crate::handles::Handle>().as_ref() };
    if flags & FSP_CLEANUP_DELETE == 0 {
        if let Some(read) = handle.and_then(|h| h.read.as_ref()) {
            read.cleanup(&context.reads);
        }
        return;
    }
    if !context.writable() {
        return;
    }
    let result = handle.ok_or(STATUS_INVALID_PARAMETER).and_then(|handle| {
        // SAFETY: only a delete Cleanup supplies a terminated name.
        let path = unsafe { checked_path(name) }?;
        crate::namespace::cleanup_delete(context, handle, &path)
    });
    if let Err(status) = result {
        // Cleanup has no reply slot. A late refusal cannot be returned or
        // replayed at Close. Keep the original failed mutation when present.
        if context.serving() {
            let serial = handle.map(|h| h.serial());
            let cause = std::io::Error::other(format!(
                "WinFsp delete Cleanup failed for serial {serial:?} with NTSTATUS {status:#x}"
            ));
            context.retain(crate::handles::OpenFailure::unowned(
                crate::data::ReadError::Request(Box::new(cause)),
            ));
        }
    }
}

/// Publish a regular file or directory and hand out its original descriptor.
///
/// # Safety
/// Keep the context and terminated name live and provide disjoint writable
/// output slots. Only a successful reply transfers the descriptor to Close.
pub unsafe extern "C" fn create(
    fs: *mut FSP_FILE_SYSTEM,
    file_name: *mut u16,
    create_options: u32,
    granted: u32,
    attributes: u32,
    _security: *mut c_void,
    allocation: u64,
    file_context: *mut *mut c_void,
    file_info: *mut FSP_FSCTL_FILE_INFO,
) -> NTSTATUS {
    if file_name.is_null() || file_context.is_null() || file_info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    unsafe { *file_context = std::ptr::null_mut() };
    let Some(context) = (unsafe { context(fs) }) else {
        return STATUS_INVALID_PARAMETER;
    };
    // WinFsp constructs an open descriptor even for an ordinary create.
    // It owns that memory. This volume does not advertise PersistentAcls.
    if !context.writable() {
        return STATUS_ACCESS_DENIED;
    }
    let name = match unsafe { checked_path(file_name) } {
        Ok(name) => name,
        Err(status) => return status,
    };
    match crate::named::create_open(
        context,
        &name,
        create_options & 0x00ff_ffff,
        granted,
        attributes,
        allocation,
    ) {
        Ok((handle, info, mutation)) => {
            let handle = Box::into_raw(Box::new(handle));
            // SAFETY: WinFsp supplied both output slots. Keep ownership until
            // the synchronous handoff and release of this publication ticket.
            unsafe {
                *file_info = info;
                *file_context = handle.cast();
            }
            if let Err(error) = mutation.replied() {
                unsafe { *file_context = std::ptr::null_mut() };
                let status = crate::write::failure(context, error);
                // The failed reply transfers nothing to WinFsp. Retain the original handle.
                unsafe { drop(Box::from_raw(handle)) };
                return status;
            }
            STATUS_SUCCESS
        }
        Err(status) => status,
    }
}

/// Attribute mutation is unsupported before any effect.
///
/// # Safety
/// This refusal ignores all pointers and dereferences none.
pub unsafe extern "C" fn set_basic_info(
    _fs: *mut FSP_FILE_SYSTEM,
    _file: *mut c_void,
    _attributes: u32,
    _creation: u64,
    _access: u64,
    _write: u64,
    _change: u64,
    _file_info: *mut FSP_FSCTL_FILE_INFO,
) -> NTSTATUS {
    STATUS_NOT_SUPPORTED
}

/// Rename a live entry with the requested replacement policy.
///
/// # Safety
/// Keep the original descriptor and both terminated names live until return.
pub unsafe extern "C" fn rename(
    fs: *mut FSP_FILE_SYSTEM,
    file: *mut c_void,
    file_name: *mut u16,
    new_file_name: *mut u16,
    replace: BOOLEAN,
) -> NTSTATUS {
    let Some(context) = (unsafe { context(fs) }) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !context.writable() {
        return STATUS_ACCESS_DENIED;
    }
    let Some(handle) = (unsafe { file.cast::<crate::handles::Handle>().as_ref() }) else {
        return STATUS_INVALID_PARAMETER;
    };
    let old = match unsafe { checked_path(file_name) } {
        Ok(name) => name,
        Err(status) => return status,
    };
    let new = match unsafe { checked_path(new_file_name) } {
        Ok(name) => name,
        Err(status) => return status,
    };
    crate::namespace::rename(context, handle, &old, &new, replace != 0)
        .map_or_else(|status| status, |()| STATUS_SUCCESS)
}

/// Releases the exact descriptor and lookup custody returned by Open.
/// WinFsp promises one Close for each successful open context.
///
/// # Safety
/// A non-null descriptor must come from one successful Open or Create.
/// No other callback may use it after this single transfer of ownership.
pub unsafe extern "C" fn close(_fs: *mut FSP_FILE_SYSTEM, file: *mut c_void) {
    if !file.is_null() {
        // SAFETY: a successful Open hands out one Box<Handle>, with one Close.
        let handle = unsafe { Box::from_raw(file.cast::<crate::handles::Handle>()) };
        // Handle::close retains any original failed disposal and stops admission.
        let _outcome = handle.close();
    }
}

/// WinFsp owns a terminated input string. Enforce the existing canonical path
/// byte/component grammar after strict UTF-16 decoding, never lossy substitution.
unsafe fn checked_path(name: *const u16) -> Result<String, NTSTATUS> {
    if name.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut length = 0;
    // Allow the leading backslash outside LogicalPath's UTF-8 budget.
    while length <= layerfs_content::filesystem::limits::MAXIMUM_PATH_BYTES + 1 {
        if unsafe { *name.add(length) } == 0 {
            return String::from_utf16(unsafe { std::slice::from_raw_parts(name, length) })
                .map_err(|_| STATUS_INVALID_PARAMETER);
        }
        length += 1;
    }
    Err(STATUS_INVALID_PARAMETER)
}
