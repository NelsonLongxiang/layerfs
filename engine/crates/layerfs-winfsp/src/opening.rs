//! Checked Windows paths use real kernel lookup/open observations, no native tree materialization.
use crate::{
    attributes,
    data::ReadError,
    handles::{Custody, Descriptor, Handle, OpenFailure},
    services::Context,
};
use layerfs_content::{
    filesystem::{LogicalPath, PathName},
    object::inode_leaf::InodeKind,
};
use layerfs_overlay::{KernelDirectory, OpenFile};
use layerfs_vfs::requests::KernelRead;
use layerfs_vfs::{KernelReadOperation, Refusal, ViewStat};
struct Projection {
    stat: ViewStat,
    lookups: Vec<u64>,
    file: Option<OpenFile>,
    directory: Option<KernelDirectory>,
}
use std::sync::Arc;

pub(crate) fn abort(context: &Context, mut custody: Custody, cause: ReadError) -> Arc<OpenFailure> {
    // A failed observation may have acquired a candidate with unknown completion.
    // Keep its original receipt and all known references; no guessed compensation.
    if cause.uncertain_visit() {
        let failed = Arc::new(OpenFailure {
            cause,
            cleanup: None,
            custody: Some(custody),
        });
        context.retain(failed.clone());
        return failed;
    }
    match custody.release() {
        Ok(()) => OpenFailure::unowned(cause),
        Err(cleanup) => {
            let failed = Arc::new(OpenFailure {
                cause,
                cleanup: Some(cleanup),
                custody: Some(custody),
            });
            context.retain(failed.clone());
            failed
        }
    }
}
fn visit(
    context: &Context,
    custody: &Custody,
    operation: KernelReadOperation,
) -> Result<Projection, ReadError> {
    let request = context.next_request().map_err(ReadError::Request)?;
    let answer = KernelRead::prepare(
        custody.services.clone(),
        context.mount,
        request,
        custody.serial,
        None,
        operation.clone(),
    )
    .map_err(|e| ReadError::Visit(Box::new(e)))?;
    let value = answer
        .value()
        .map(|v| Projection {
            stat: v.stat.clone(),
            lookups: match &v.original.decision {
                Some(layerfs_vfs::KernelReadDecision::Path { lookups, .. }) => lookups.clone(),
                _ => Vec::new(),
            },
            file: v.file,
            directory: v.directory,
        })
        .map_err(ReadError::Refused);
    if let Ok(value) = &value {
        if let KernelReadOperation::Inspect { names, acquire } = &operation {
            let complete = if *acquire {
                value.lookups.len() == names.len()
                    && value.lookups.last() == Some(&value.stat.serial)
            } else {
                value.lookups.is_empty()
            };
            if !complete {
                return Err(ReadError::Visit(Box::new(answer.retain(Box::new(
                    std::io::Error::other("path observation returned inconsistent ownership"),
                )))));
            }
        }
        if matches!(
            operation,
            KernelReadOperation::Open { .. } | KernelReadOperation::Opendir { .. }
        ) && value.stat.serial != custody.serial
            || matches!(operation, KernelReadOperation::Open { .. }) && value.file.is_none()
            || matches!(operation, KernelReadOperation::Opendir { .. }) && value.directory.is_none()
        {
            return Err(ReadError::Visit(Box::new(answer.retain(Box::new(
                std::io::Error::other(
                    "Open omitted original descriptor or returned a foreign serial",
                ),
            )))));
        }
    }
    answer
        .dispose()
        .map_err(|e| ReadError::Visit(Box::new(e)))?;
    value
}
#[derive(Clone, Copy)]
pub(crate) struct Access {
    pub writable: bool,
    pub append_only: bool,
    pub deletable: bool,
}

impl Access {
    pub(crate) fn checked(context: &Context, options: u32, granted: u32) -> Result<Self, Refusal> {
        const WRITE_DATA: u32 = 2;
        const APPEND: u32 = 4;
        const DELETE: u32 = 0x10000;
        const DELETE_CHILD: u32 = 0x40;
        const WRITE_RIGHTS: u32 =
            WRITE_DATA | APPEND | 0x10 | 0x100 | 0x4000_0000 | DELETE | DELETE_CHILD;
        const UNSUPPORTED: u32 = 0x40000 | 0x80000 | 0x1000_0000;
        // Backup intent grants no special access here. The FSD handles the
        // synchronous, sequential, random and nonbuffered I/O hints.
        // Local opens never recall offline content. WinFsp passes this
        // hint on ordinary .NET opens too. It grants no additional rights.
        const FILE_OPEN_NO_RECALL: u32 = 0x40_0000;
        const ALLOWED: u32 =
            1 | 2 | 4 | 8 | 0x10 | 0x20 | 0x40 | 0x800 | 0x4000 | 0x20_0000 | FILE_OPEN_NO_RECALL;
        if !context.writable() && granted & WRITE_RIGHTS != 0 {
            return Err(Refusal::NotPermitted);
        }
        if options & !ALLOWED != 0 || granted & UNSUPPORTED != 0 {
            return Err(Refusal::Unsupported);
        }
        if options & 1 != 0 && options & 0x40 != 0 {
            return Err(Refusal::Invalid);
        }
        let write = granted & (WRITE_DATA | 0x4000_0000) != 0;
        let append = granted & APPEND != 0;
        Ok(Self {
            writable: write || append,
            append_only: append && !write,
            // DELETE_CHILD belongs to a parent and does not authorize
            // changing the name of the directory itself.
            deletable: granted & DELETE != 0,
        })
    }
}

pub(crate) fn parse(path: &str) -> Result<LogicalPath, Arc<OpenFailure>> {
    if path.contains(':') {
        return Err(OpenFailure::unowned(ReadError::Refused(
            Refusal::Unsupported,
        )));
    }
    let normalized = path.replace(char::from(92), "/");
    LogicalPath::new(normalized.strip_prefix('/').unwrap_or(&normalized))
        .map_err(|_| OpenFailure::unowned(ReadError::Refused(Refusal::Invalid)))
}

fn begin(context: &Context) -> Result<Custody, Arc<OpenFailure>> {
    let visit_guard = context
        .admission
        .enter()
        .map_err(|e| OpenFailure::unowned(ReadError::Request(Box::new(e))))?;
    let services = context
        .acquire()
        .map_err(|e| OpenFailure::unowned(ReadError::Request(e)))?;
    Ok(Custody {
        services,
        mount: context.mount,
        serial: context.mount.root_serial(),
        descriptor: None,
        lookups: Vec::new(),
        _visit: visit_guard,
    })
}

/// Keep every path lookup on its original request until the consumer
/// transfers it to a descriptor or explicitly releases it.
pub(crate) fn walk(
    context: &Context,
    path: &LogicalPath,
) -> Result<(Custody, ViewStat), Arc<OpenFailure>> {
    let mut custody = begin(context)?;
    if let Some(operation) = KernelReadOperation::inspect(path, true) {
        let value = match visit(context, &custody, operation) {
            Ok(value) => value,
            Err(cause) => return Err(abort(context, custody, cause)),
        };
        custody.serial = value.stat.serial;
        custody.lookups = value.lookups;
        return Ok((custody, value.stat));
    }
    // Lookup checks the live parent and its type in the same owner visit
    // that resolves the child. Only a root open needs a separate Getattr.
    let mut stat = None;
    for name in path.components() {
        let name = PathName::from_bytes(name).expect("LogicalPath validated each component");
        match visit(
            context,
            &custody,
            KernelReadOperation::Lookup {
                parent: custody.serial,
                name,
            },
        ) {
            Ok(value) => {
                custody.serial = value.stat.serial;
                custody.lookups.push(custody.serial);
                stat = Some(value.stat);
            }
            Err(cause) => return Err(abort(context, custody, cause)),
        }
    }
    let stat = match stat {
        Some(stat) => stat,
        None => match visit(
            context,
            &custody,
            KernelReadOperation::Getattr {
                serial: custody.serial,
            },
        ) {
            Ok(value) => value.stat,
            Err(cause) => return Err(abort(context, custody, cause)),
        },
    };
    Ok((custody, stat))
}

/// Both Open and a published Mkdir use the exact serial held by custody.
/// No second path resolution can switch the directory being opened.
pub(crate) fn opendir(
    context: &Context,
    custody: &Custody,
) -> Result<(ViewStat, Descriptor), ReadError> {
    let value = visit(
        context,
        custody,
        KernelReadOperation::Opendir {
            serial: custody.serial,
        },
    )?;
    let id = value
        .directory
        .ok_or(ReadError::Invalid("Opendir omitted its descriptor"))?
        .owner_id();
    Ok((value.stat, Descriptor::Directory(id)))
}

/// An acquired handle is closed explicitly. A failure never authorizes
/// replay or disposal of unknown candidates.
pub fn open(
    context: &Context,
    path: &str,
    options: u32,
    access: u32,
) -> Result<Handle, Arc<OpenFailure>> {
    let reads_data = access & 1 != 0;
    // Only FILE_READ_EA, FILE_READ_ATTRIBUTES, DELETE, READ_CONTROL and
    // SYNCHRONIZE. Execute, generic and unknown rights still need Open.
    const METADATA: u32 = 0x8 | 0x80 | 0x1_0000 | 0x2_0000 | 0x10_0000;
    let metadata_only = access & !METADATA == 0;
    let access = Access::checked(context, options, access)
        .map_err(|reason| OpenFailure::unowned(ReadError::Refused(reason)))?;
    let generation = context.view.generation();
    let (mut custody, stat) = walk(context, &parse(path)?)?;
    let directory = stat.kind == InodeKind::Directory;
    if stat.kind == InodeKind::Symlink {
        return Err(abort(
            context,
            custody,
            ReadError::Refused(Refusal::Unsupported),
        ));
    }
    // FileOpenTargetDirectory opens a rename destination's parent with
    // FILE_ADD_FILE or FILE_ADD_SUBDIRECTORY. These use the same bits as
    // WRITE_DATA and APPEND on files. A directory still gets only Opendir
    // and a directory descriptor, which can never perform file writes.
    if access.writable && stat.metadata.mode & 0o222 == 0 {
        return Err(abort(
            context,
            custody,
            ReadError::Refused(Refusal::NotPermitted),
        ));
    }
    if directory && options & 0x40 != 0 {
        return Err(abort(
            context,
            custody,
            ReadError::Refused(Refusal::IsDirectory),
        ));
    }
    if !directory && options & 1 != 0 {
        return Err(abort(
            context,
            custody,
            ReadError::Refused(Refusal::NotDirectory),
        ));
    }
    if let Err(cause) = attributes::file_info(&stat) {
        return Err(abort(context, custody, cause));
    }
    if (access.writable || access.deletable) && context.before_change().is_err() {
        return Err(abort(
            context,
            custody,
            ReadError::Invalid("disk owner disconnected"),
        ));
    }
    let opened = if directory {
        opendir(context, &custody)
    } else if metadata_only {
        Ok((stat, Descriptor::Metadata))
    } else {
        visit(
            context,
            &custody,
            KernelReadOperation::Open {
                serial: custody.serial,
                writable: access.writable,
            },
        )
        .and_then(|value| {
            let id = value
                .file
                .ok_or(ReadError::Invalid("Open omitted its descriptor"))?
                .owner_id();
            Ok((value.stat, Descriptor::File(id)))
        })
    };
    let (stat, descriptor) = match opened {
        Ok(opened) => opened,
        Err(cause) => return Err(abort(context, custody, cause)),
    };
    custody.descriptor = Some(descriptor);
    if descriptor != Descriptor::Metadata {
        // Open and Opendir returned a new observation. A metadata handle
        // keeps the lookup stat already validated before the notification.
        if let Err(cause) = attributes::file_info(&stat) {
            return Err(abort(context, custody, cause));
        }
    }
    Ok(Handle {
        generation,
        read: (reads_data && !directory && !access.writable && !access.deletable)
            .then(|| crate::mapped_reads::Read::new(path, &context.reads)),
        custody: Some(custody),
        stat,
        access,
        retained: context.retained.clone(),
    })
}

/// A security query projects attributes without retaining a kernel
/// owner. Longer paths still use bounded ordinary lookup visits and
/// release their exact references before returning.
pub fn resolve_stat(context: &Context, path: &str) -> Result<ViewStat, Arc<OpenFailure>> {
    let path = parse(path)?;
    if let Some(operation) = KernelReadOperation::inspect(&path, false) {
        let custody = begin(context)?;
        return match visit(context, &custody, operation) {
            Ok(value) => Ok(value.stat),
            Err(error) => Err(abort(context, custody, error)),
        };
    }
    let (mut custody, stat) = walk(context, &path)?;
    if let Err(cause) = custody.release() {
        // The first disposal failed; retain its exact remaining lookups and
        // never retry that forget through the ordinary abort cleanup path.
        let failure = Arc::new(OpenFailure {
            cause: ReadError::Request(cause),
            cleanup: None,
            custody: Some(custody),
        });
        context.retain(failure.clone());
        return Err(failure);
    }
    Ok(stat)
}
