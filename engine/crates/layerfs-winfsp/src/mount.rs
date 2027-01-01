//! One mount over the shared services.
use crate::ffi;
use crate::services::Context;

/// A mounted WinFsp file system: dropping it stops the dispatcher,
/// removes the mount point and deletes the file system object.
pub struct Mounted {
    raw: *mut ffi::FSP_FILE_SYSTEM,
    #[cfg(feature = "session-drive")]
    link: Option<std::os::windows::io::OwnedHandle>,
    context: Option<Box<Context>>,
    // WinFsp retains Interface until Delete completes; stable allocation, no leak.
    _interface: Box<ffi::FSP_FILE_SYSTEM_INTERFACE>,
}

impl Mounted {
    pub fn context(&self) -> &Context {
        self.context.as_deref().expect("live dispatcher context")
    }

    fn stop(&mut self) {
        if !self.raw.is_null() {
            #[cfg(feature = "session-drive")]
            drop(self.link.take());
            // SAFETY: only this owner can stop/delete the original object. Its
            // UserContext and interface remain pinned until after Delete.
            unsafe {
                ffi::FspFileSystemStopDispatcher(self.raw);
                #[cfg(not(feature = "session-drive"))]
                ffi::FspFileSystemRemoveMountPoint(self.raw);
                ffi::FspFileSystemDelete(self.raw);
            }
            self.raw = std::ptr::null_mut();
        }
    }

    /// Consume the original native owner. Keep its Context until the caller
    /// verifies the stop acknowledgement, device mapping and engine revocation.
    pub fn shutdown(mut self) -> Box<Context> {
        self.stop();
        self.context.take().expect("owned dispatcher context")
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Before StartDispatcher no callback can own an engine request. An error
/// from StartDispatcher itself does not establish that same boundary.
pub enum StartFailure {
    BeforeDispatcher(String),
    Dispatcher(String, Box<Context>),
}

unsafe extern "C" fn dispatcher_stopped(fs: *mut ffi::FSP_FILE_SYSTEM, normally: ffi::BOOLEAN) {
    // SAFETY: WinFsp delivers this final callback before Delete. The Context
    // remains at its boxed address for that whole interval.
    if !fs.is_null() {
        if let Some(context) = unsafe { (*fs).UserContext.cast::<Context>().as_ref() } {
            context.dispatcher_stopped(normally != 0);
        }
    }
}

fn volume_serial() -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    // Distinct nonzero serials for successive volumes in this process. A
    // Windows volume serial is only a hint, never the engine's owner token.
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    1 + ((u64::from(std::process::id().rotate_left(16)) + u64::from(n)) % u64::from(u32::MAX))
        as u32
}

/// Start exactly the drive selected and held by this caller. There is no
/// automatic second attempt if the operating system assigns it elsewhere.
pub fn start(claim: &crate::drive::DriveClaim, context: Context) -> Result<Mounted, StartFailure> {
    let interface = interface();
    // The private read-only disk cannot write, commit or accept a new
    // branch head. Its file attributes are stable for the mount lifetime.
    let immutable = !context.writable() && context.view.generation().is_some();
    let params = ffi::FSP_FSCTL_VOLUME_PARAMS {
        Version: std::mem::size_of::<ffi::FSP_FSCTL_VOLUME_PARAMS>() as u16,
        SectorSize: 512,
        SectorsPerAllocationUnit: 1,
        MaxComponentLength: 255,
        VolumeCreationTime: 0,
        VolumeSerialNumber: volume_serial(),
        TransactTimeout: 0,
        IrpTimeout: 600000,
        IrpCapacity: 1000,
        // No driver metadata reuse for writable or externally mutable views.
        FileInfoTimeout: if immutable { 1_000 } else { 0 },
        // Case-sensitive, case-preserving, Unicode. Each Open returns a
        // distinct descriptor (UmFileContextIsUserContext2). Flush and purge
        // the kernel file cache on cleanup before releasing that descriptor.
        // PostCleanupWhenModifiedOnly suppresses clean round trips.
        // Only Close releases handles, including delayed mapped readers.
        Flags: 0b111
            | (1 << 10)
            | (1 << 14)
            | (1 << 16)
            | if context.writable() { 0 } else { 1 << 9 },
        Prefix: [0; 192],
        FileSystemName: {
            // LayerFS marker: the volume names its file system.
            let mut name = [0u16; 16];
            for (slot, unit) in name.iter_mut().zip("LayerFS".encode_utf16()) {
                *slot = unit;
            }
            name
        },
        // V1 timeout overrides. Never extend security, directory reply,
        // volume, stream or extended attribute cache lifetimes.
        AdditionalFlags: if immutable { 0b1_1111 } else { 0 },
        VolumeInfoTimeout: 0,
        DirInfoTimeout: 0,
        SecurityTimeout: 0,
        StreamInfoTimeout: 0,
        EaTimeout: 0,
        FsextControlCode: 0,
        Reserved32: [0],
        Reserved64: [0; 2],
    };
    let mut device: Vec<u16> = "WinFsp.Disk\0".encode_utf16().collect();
    let interface = Box::new(interface);
    let mut context = Box::new(context);
    let mut raw: *mut ffi::FSP_FILE_SYSTEM = std::ptr::null_mut();
    let status = unsafe {
        ffi::FspFileSystemCreate(device.as_mut_ptr(), &params, interface.as_ref(), &mut raw)
    };
    if status < 0 {
        return Err(StartFailure::BeforeDispatcher(format!(
            "FspFileSystemCreate: {status:#x}"
        )));
    }
    unsafe {
        // SAFETY: successful creation initializes the fixed VolumeName
        // array. Copy the name before handing off the immutable Context.
        context.volume = crate::mapped_reads::volume(&(*raw).VolumeName);
        // The foreign runtime only passes this immutable address back.
        (*raw).UserContext = std::ptr::from_ref(context.as_ref()).cast_mut().cast();
    }
    #[cfg(not(feature = "session-drive"))]
    {
        let mut point: Vec<u16> = claim
            .letter()
            .point()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: the newly created disk owns the raw pointer and point is terminated.
        let status = unsafe { ffi::FspFileSystemSetMountPoint(raw, point.as_mut_ptr()) };
        if status < 0 {
            unsafe { ffi::FspFileSystemDelete(raw) };
            return Err(StartFailure::BeforeDispatcher(format!(
                "FspFileSystemSetMountPoint: {status:#x}"
            )));
        }
    }
    #[cfg(feature = "session-drive")]
    let link = {
        let Some(identity) = context.volume.as_deref() else {
            // SAFETY: creation succeeded and no dispatcher has started.
            unsafe { ffi::FspFileSystemDelete(raw) };
            return Err(StartFailure::BeforeDispatcher("invalid disk volume".into()));
        };
        match claim.attach(identity) {
            Ok(link) => link,
            Err(error) => {
                // SAFETY: no dispatcher has run. Any unconfirmed link was dropped.
                unsafe { ffi::FspFileSystemDelete(raw) };
                return Err(StartFailure::BeforeDispatcher(error.to_string()));
            }
        }
    };
    // SAFETY: the interface and callback context are ready and pinned.
    let status = unsafe { ffi::FspFileSystemStartDispatcher(raw, 0) };
    if status < 0 {
        #[cfg(feature = "session-drive")]
        drop(link);
        // SAFETY: reverse only the publication mechanism selected by this build.
        unsafe {
            #[cfg(not(feature = "session-drive"))]
            ffi::FspFileSystemRemoveMountPoint(raw);
            ffi::FspFileSystemDelete(raw);
        }
        return Err(StartFailure::Dispatcher(
            format!("FspFileSystemStartDispatcher: {status:#x}"),
            context,
        ));
    }
    Ok(Mounted {
        raw,
        #[cfg(feature = "session-drive")]
        link: Some(link),
        context: Some(context),
        _interface: interface,
    })
}

/// The full operation table over the daemon services.
fn interface() -> ffi::FSP_FILE_SYSTEM_INTERFACE {
    ffi::FSP_FILE_SYSTEM_INTERFACE {
        GetVolumeInfo: Some(crate::callbacks::get_volume_info),
        SetVolumeLabel: None,
        GetSecurityByName: Some(crate::callbacks::get_security_by_name),
        Create: Some(crate::callbacks::create),
        Open: Some(crate::callbacks::open),
        Overwrite: Some(crate::callbacks::overwrite),
        Cleanup: Some(crate::callbacks::cleanup),
        Close: Some(crate::callbacks::close),
        Read: Some(crate::callbacks::read),
        Write: Some(crate::callbacks::write),
        Flush: Some(crate::callbacks::flush),
        GetFileInfo: Some(crate::callbacks::get_file_info),
        SetBasicInfo: Some(crate::callbacks::set_basic_info),
        SetFileSize: Some(crate::callbacks::set_file_size),
        CanDelete: Some(crate::callbacks::can_delete),
        SetDelete: Some(crate::callbacks::set_delete),
        Rename: Some(crate::callbacks::rename),
        GetSecurity: None,
        SetSecurity: None,
        ReadDirectory: Some(crate::callbacks::read_directory),
        ResolveReparsePoints: None,
        GetReparsePoint: None,
        SetReparsePoint: None,
        DeleteReparsePoint: None,
        GetStreamInfo: None,
        GetDirInfoByName: None,
        Control: None,
        DispatcherStopped: Some(dispatcher_stopped),
        ..Default::default()
    }
}

/// The kernel drive bitmask (bit 0 = A:); one safe read for callers
/// that must pick a free drive letter without unsafe code.
pub fn logical_drives() -> u32 {
    unsafe { crate::ffi::GetLogicalDrives() }
}
