//! Exact inode/descriptor identity and explicit disposal for one WinFsp Open.
use crate::{
    data::ReadError,
    services::{block_on, Context, Retained},
};
use layerfs_overlay::KernelMount;
use layerfs_vfs::{
    ports::mount::{RequestServices, ServiceError},
    requests::KernelRead,
};
use layerfs_vfs::{KernelReadOperation, ViewStat};
use std::{fmt, sync::Arc};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Descriptor {
    File(u64),
    Directory(u64),
    /// A live kernel lookup owns this regular file through Close. This
    /// handle has no data rights and consumes no open-file descriptor.
    Metadata,
}
impl Descriptor {
    pub fn id(self) -> Option<u64> {
        match self {
            Self::File(id) | Self::Directory(id) => Some(id),
            Self::Metadata => None,
        }
    }
}
pub struct Handle {
    pub(crate) read: Option<crate::mapped_reads::Read>,
    pub(crate) custody: Option<Custody>,
    pub(crate) stat: ViewStat,
    pub(crate) generation: Option<u64>,
    pub(crate) access: crate::opening::Access,
    pub(crate) retained: Arc<Retained>,
}
pub(crate) struct Custody {
    pub services: Arc<dyn RequestServices>,
    pub mount: KernelMount,
    pub serial: u64,
    pub descriptor: Option<Descriptor>,
    pub lookups: Vec<u64>,
    // Last to drop, after the request services and lookup custody.
    pub _visit: crate::admission::Visit,
}
impl fmt::Debug for Custody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenCustody")
            .field("mount", &self.mount)
            .field("serial", &self.serial)
            .field("descriptor", &self.descriptor)
            .field("lookups", &self.lookups)
            .finish_non_exhaustive()
    }
}
impl fmt::Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handle")
            .field("custody", &self.custody)
            .finish()
    }
}
#[derive(Debug)]
pub struct OpenFailure {
    pub cause: ReadError,
    pub cleanup: Option<ServiceError>,
    pub(crate) custody: Option<Custody>,
}
impl fmt::Display for OpenFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.cause.fmt(f)
    }
}
impl std::error::Error for OpenFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}
impl OpenFailure {
    pub fn status(&self) -> crate::ffi::NTSTATUS {
        if self.cleanup.is_some() || self.custody.is_some() {
            crate::ffi::STATUS_IO_DEVICE_ERROR
        } else {
            self.cause.status()
        }
    }
    pub fn remaining_descriptor(&self) -> Option<Descriptor> {
        self.custody.as_ref().and_then(|c| c.descriptor)
    }
    pub fn remaining_lookups(&self) -> &[u64] {
        self.custody.as_ref().map_or(&[], |c| c.lookups.as_slice())
    }
    pub(crate) fn unowned(cause: ReadError) -> Arc<Self> {
        Arc::new(Self {
            cause,
            cleanup: None,
            custody: None,
        })
    }
}
impl Custody {
    /// Only definite successful disposal removes identity. First error stops cleanup.
    pub fn release(&mut self) -> Result<(), ServiceError> {
        if let Some(descriptor) = self.descriptor {
            match descriptor {
                Descriptor::Metadata => (),
                Descriptor::File(id) => drop(block_on(self.services.close_file(
                    self.mount,
                    self.serial,
                    id,
                ))?),
                Descriptor::Directory(id) => drop(block_on(self.services.close_directory(
                    self.mount,
                    self.serial,
                    id,
                ))?),
            }
            self.descriptor = None;
        }
        while let Some(&serial) = self.lookups.last() {
            drop(block_on(self.services.forget(self.mount, serial, 1, None))?);
            self.lookups.pop();
        }
        Ok(())
    }
}
impl Handle {
    fn owned(&self) -> &Custody {
        self.custody.as_ref().expect("unconsumed Open")
    }
    pub fn serial(&self) -> u64 {
        self.owned().serial
    }
    pub fn descriptor(&self) -> Descriptor {
        self.owned()
            .descriptor
            .expect("acknowledged Open descriptor")
    }
    pub(crate) fn writable(&self) -> bool {
        self.access.writable
    }
    pub(crate) fn deletable(&self) -> bool {
        self.access.deletable
    }
    pub(crate) fn append_only(&self) -> bool {
        self.access.append_only
    }
    pub fn initial_stat(&self) -> &ViewStat {
        &self.stat
    }
    pub(crate) fn belongs(&self, context: &Context) -> bool {
        self.owned().mount == context.mount
    }
    pub fn stat(&self, context: &Context) -> Result<ViewStat, ReadError> {
        if !self.belongs(context) {
            return Err(ReadError::Invalid("foreign mount handle"));
        }
        if !Arc::ptr_eq(&self.retained, &context.retained) {
            return Err(ReadError::Invalid("foreign disk handle"));
        }
        // Even an unchanged handle must observe a stopped fence or
        // a poisoned binding. Only the Getattr visit can be elided.
        let services = context.acquire().map_err(ReadError::Request)?;
        if let Some(opened) = self.generation {
            if context.view.generation() == Some(opened) && context.serving() {
                return Ok(self.stat.clone());
            }
        }
        let request = context.next_request().map_err(ReadError::Request)?;
        let answer = KernelRead::prepare(
            services,
            context.mount,
            request,
            self.serial(),
            self.descriptor().id(),
            KernelReadOperation::Getattr {
                serial: self.serial(),
            },
        )
        .map_err(|e| ReadError::Visit(Box::new(e)))?;
        // Independent stat bytes, not a clone of the original observation Arc.
        let stat = answer
            .value()
            .map(|v| v.stat.clone())
            .map_err(ReadError::Refused);
        answer
            .dispose()
            .map_err(|e| ReadError::Visit(Box::new(e)))?;
        stat
    }
    pub fn close(mut self) -> Result<(), Arc<OpenFailure>> {
        // Close owns the descriptor now. Stop advertising its name before
        // releasing the visit that can wake a waiting Commit.
        drop(self.read.take());
        if let Err(error) = self.custody.as_mut().expect("one explicit close").release() {
            let custody = self
                .custody
                .take()
                .expect("original failed disposal custody");
            let failure = Arc::new(OpenFailure {
                cause: ReadError::Request(error),
                cleanup: None,
                custody: Some(custody),
            });
            self.retained.record(failure.clone());
            return Err(failure);
        }
        self.custody.take();
        Ok(())
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        if let Some(custody) = self.custody.take() {
            self.retained.record(Arc::new(OpenFailure {
                cause: ReadError::Invalid("Open dropped without Close"),
                cleanup: None,
                custody: Some(custody),
            }));
        }
    }
}
