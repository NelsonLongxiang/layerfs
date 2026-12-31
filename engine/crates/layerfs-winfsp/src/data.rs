//! WinFsp data reads: preserve definite refusals and original failed requests.
use crate::services::Context;
use layerfs_vfs::Refusal;
use layerfs_vfs::{
    ports::mount::{Fenced, ServiceError},
    requests::{KernelData, ReadDataInput, ReadFailure},
};
use std::{error::Error, fmt};

/// A refused inode is not EOF; a failed visit keeps its original request custody.
#[derive(Debug)]
pub enum ReadError {
    Refused(Refusal),
    Request(ServiceError),
    Visit(Box<ReadFailure>),
    Invalid(&'static str),
}
impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(reason) => write!(f, "read refused: {reason:?}"),
            Self::Request(error) => write!(f, "read request: {error}"),
            Self::Visit(error) => write!(f, "read visit: {error}"),
            Self::Invalid(reason) => write!(f, "invalid read: {reason}"),
        }
    }
}
impl Error for ReadError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Request(error) => Some(error.as_ref()),
            Self::Visit(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}
impl ReadError {
    pub(crate) fn uncertain_visit(&self) -> bool {
        matches!(self, Self::Visit(failure)
            if !failure.fenced() && !failure.stale() && failure.base_demand().is_none())
    }

    /// A foreign caller sees only NTSTATUS. Keep an uncertain request on its
    /// original mount before returning across the callback boundary.
    pub(crate) fn callback_status(self, context: &Context) -> crate::ffi::NTSTATUS {
        let status = self.status();
        if self.uncertain_visit() {
            context.retain(crate::handles::OpenFailure::unowned(self));
        }
        status
    }

    /// Keep exact causes above; this is only the Windows boundary result.
    pub fn status(&self) -> crate::ffi::NTSTATUS {
        use crate::ffi::*;
        match self {
            Self::Refused(Refusal::Missing) => STATUS_OBJECT_NAME_NOT_FOUND,
            Self::Refused(Refusal::IsDirectory) => STATUS_FILE_IS_A_DIRECTORY,
            Self::Refused(Refusal::NotDirectory) => STATUS_NOT_A_DIRECTORY,
            Self::Refused(Refusal::NotPermitted) => STATUS_ACCESS_DENIED,
            Self::Refused(Refusal::Unsupported) => STATUS_NOT_SUPPORTED,
            Self::Refused(_) | Self::Invalid(_) => STATUS_INVALID_PARAMETER,
            Self::Request(error) if error.is::<Fenced>() => STATUS_CANCELLED,
            Self::Request(error)
                if matches!(error.downcast_ref::<std::io::Error>(),
                Some(error) if error.kind() == std::io::ErrorKind::PermissionDenied) =>
            {
                STATUS_ACCESS_DENIED
            }
            Self::Visit(error) if error.fenced() => STATUS_CANCELLED,
            Self::Visit(error) if error.stale() => STATUS_OBJECT_NAME_NOT_FOUND,
            Self::Request(_) | Self::Visit(_) => STATUS_IO_DEVICE_ERROR,
        }
    }
}

/// Read one engine window. A successful empty window alone means no bytes.
fn window(
    context: &Context,
    serial: u64,
    handle: u64,
    offset: u64,
    length: u32,
) -> Result<KernelData, ReadError> {
    if length as usize > layerfs_overlay::READ_WINDOW
        || offset.checked_add(u64::from(length)).is_none()
    {
        return Err(ReadError::Invalid("engine window or offset overflow"));
    }
    let _visit = context
        .admission
        .enter()
        .map_err(|e| ReadError::Request(Box::new(e)))?;
    let services = context
        .services
        .request(&context.fence)
        .map_err(ReadError::Request)?;
    let request = context.next_request().map_err(ReadError::Request)?;
    let outcome = KernelData::read(
        services,
        context.mount,
        request,
        serial,
        Some(handle),
        ReadDataInput::File { offset, length },
    )
    .map_err(|failure| ReadError::Visit(Box::new(failure)))?;
    match outcome {
        Ok(data) => {
            if data.bytes().len() > length as usize {
                return Err(ReadError::Invalid(
                    "engine returned more than the requested window",
                ));
            }
            Ok(data)
        }
        Err(refusal) => Err(ReadError::Refused(refusal)),
    }
}

/// Shared bounded-copy loop. The WinFsp callback can write foreign, possibly
/// uninitialized output without creating an invalid initialized Rust slice.
pub(crate) fn read_windows(
    context: &Context,
    serial: u64,
    handle: u64,
    offset: u64,
    length: usize,
    mut copy: impl FnMut(usize, &[u8]),
) -> Result<usize, ReadError> {
    offset
        .checked_add(u64::try_from(length).map_err(|_| ReadError::Invalid("buffer length"))?)
        .ok_or(ReadError::Invalid("offset overflow"))?;
    let mut copied = 0;
    while copied < length {
        let wanted = (length - copied).min(layerfs_overlay::READ_WINDOW);
        let window = window(
            context,
            serial,
            handle,
            offset + copied as u64,
            wanted as u32,
        )?;
        // The visit owns the bytes until the foreign buffer has its copy.
        let count = window.bytes().len();
        if count != 0 {
            copy(copied, window.bytes());
        }
        copied += count;
        if count < wanted {
            break;
        }
    }
    Ok(copied)
}
