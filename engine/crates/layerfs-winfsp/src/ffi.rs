//! WinFsp x64 C ABI from the installed winfsp.h/fsctl.h public contract.
//! Callback pointees not interpreted here stay opaque, never callable guesses.
#![allow(non_snake_case, non_camel_case_types, dead_code)]
use std::ffi::c_void;
#[cfg(all(windows, not(target_arch = "x86_64")))]
compile_error!("the audited WinFsp FFI currently supports x86_64 Windows only");
pub type NTSTATUS = i32;
pub type BOOLEAN = u8;
pub const STATUS_SUCCESS: NTSTATUS = 0;
pub const STATUS_END_OF_FILE: NTSTATUS = 0xC0000011u32 as i32;
pub const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC0000002u32 as i32;
pub const STATUS_OBJECT_NAME_NOT_FOUND: NTSTATUS = 0xC0000034u32 as i32;
pub const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000000Du32 as i32;
pub const STATUS_ACCESS_DENIED: NTSTATUS = 0xC0000022u32 as i32;
pub const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC0000023u32 as i32;
pub const STATUS_FILE_IS_A_DIRECTORY: NTSTATUS = 0xC00000BAu32 as i32;
pub const STATUS_NOT_A_DIRECTORY: NTSTATUS = 0xC0000103u32 as i32;
pub const STATUS_NOT_SUPPORTED: NTSTATUS = 0xC00000BBu32 as i32;
pub const STATUS_CANCELLED: NTSTATUS = 0xC0000120u32 as i32;
pub const STATUS_IO_DEVICE_ERROR: NTSTATUS = 0xC0000185u32 as i32;

/// Library-owned object; operations/guards are opaque and never invoked by Rust.
#[repr(C)]
pub struct FSP_FILE_SYSTEM {
    pub Version: u16,
    pub UserContext: *mut c_void,
    pub VolumeName: [u16; 256],
    pub VolumeHandle: *mut c_void,
    pub EnterOperation: *const c_void,
    pub LeaveOperation: *const c_void,
    pub Operations: [*const c_void; 22],
    pub Interface: *const FSP_FILE_SYSTEM_INTERFACE,
    pub DispatcherThread: *mut c_void,
    pub DispatcherThreadCount: u32,
    pub DispatcherResult: NTSTATUS,
    pub MountPoint: *mut u16,
    pub MountHandle: *mut c_void,
    pub DebugLog: u32,
    pub OpGuardStrategy: i32,
    pub OpGuardLock: *mut c_void,
    pub UmFileContextIsUserContext2: BOOLEAN,
    pub UmFileContextIsFullContext: BOOLEAN,
    pub UmFlags: u16,
}

/// 504-byte V1 volume contract; Flags and AdditionalFlags hold the C bitfields.
#[repr(C)]
pub struct FSP_FSCTL_VOLUME_PARAMS {
    pub Version: u16,
    pub SectorSize: u16,
    pub SectorsPerAllocationUnit: u16,
    pub MaxComponentLength: u16,
    pub VolumeCreationTime: u64,
    pub VolumeSerialNumber: u32,
    pub TransactTimeout: u32,
    pub IrpTimeout: u32,
    pub IrpCapacity: u32,
    pub FileInfoTimeout: u32,
    pub Flags: u32,
    pub Prefix: [u16; 192],
    pub FileSystemName: [u16; 16],
    pub AdditionalFlags: u32,
    pub VolumeInfoTimeout: u32,
    pub DirInfoTimeout: u32,
    pub SecurityTimeout: u32,
    pub StreamInfoTimeout: u32,
    pub EaTimeout: u32,
    pub FsextControlCode: u32,
    pub Reserved32: [u32; 1],
    pub Reserved64: [u64; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FSP_FSCTL_VOLUME_INFO {
    pub TotalSize: u64,
    pub FreeSize: u64,
    pub VolumeLabelLength: u16,
    pub VolumeLabel: [u16; 32],
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FSP_FSCTL_FILE_INFO {
    pub FileAttributes: u32,
    pub ReparseTag: u32,
    pub AllocationSize: u64,
    pub FileSize: u64,
    pub CreationTime: u64,
    pub LastAccessTime: u64,
    pub LastWriteTime: u64,
    pub ChangeTime: u64,
    pub IndexNumber: u64,
    pub HardLinks: u32,
    pub EaSize: u32,
}
#[repr(C)]
pub union FSP_FSCTL_DIR_INFO_POSITION {
    pub NextOffset: u64,
    pub Padding: [u8; 24],
}
#[repr(C)]
pub struct FSP_FSCTL_DIR_INFO {
    pub Size: u16,
    pub FileInfo: FSP_FSCTL_FILE_INFO,
    pub Position: FSP_FSCTL_DIR_INFO_POSITION,
    pub FileNameBuf: [u16; 0],
}

/// All 64 slots stay present, including unsupported callbacks and reserved tail.
#[repr(C)]
#[derive(Default)]
pub struct FSP_FILE_SYSTEM_INTERFACE {
    pub GetVolumeInfo:
        Option<unsafe extern "C" fn(*mut FSP_FILE_SYSTEM, *mut FSP_FSCTL_VOLUME_INFO) -> NTSTATUS>,
    pub SetVolumeLabel: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut u16,
            *mut FSP_FSCTL_VOLUME_INFO,
        ) -> NTSTATUS,
    >,
    pub GetSecurityByName: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut u16,
            *mut u32,
            *mut c_void,
            *mut usize,
        ) -> NTSTATUS,
    >,
    pub Create: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut u16,
            u32,
            u32,
            u32,
            *mut c_void,
            u64,
            *mut *mut c_void,
            *mut FSP_FSCTL_FILE_INFO,
        ) -> NTSTATUS,
    >,
    pub Open: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut u16,
            u32,
            u32,
            *mut *mut c_void,
            *mut FSP_FSCTL_FILE_INFO,
        ) -> NTSTATUS,
    >,
    pub Overwrite: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            u32,
            BOOLEAN,
            u64,
            *mut FSP_FSCTL_FILE_INFO,
        ) -> NTSTATUS,
    >,
    pub Cleanup: Option<unsafe extern "C" fn(*mut FSP_FILE_SYSTEM, *mut c_void, *mut u16, u32)>,
    pub Close: Option<unsafe extern "C" fn(*mut FSP_FILE_SYSTEM, *mut c_void)>,
    pub Read: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut c_void,
            u64,
            u32,
            *mut u32,
        ) -> NTSTATUS,
    >,
    pub Write: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut c_void,
            u64,
            u32,
            BOOLEAN,
            BOOLEAN,
            *mut u32,
            *mut FSP_FSCTL_FILE_INFO,
        ) -> NTSTATUS,
    >,
    pub Flush: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut FSP_FSCTL_FILE_INFO,
        ) -> NTSTATUS,
    >,
    pub GetFileInfo: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut FSP_FSCTL_FILE_INFO,
        ) -> NTSTATUS,
    >,
    pub SetBasicInfo: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            u32,
            u64,
            u64,
            u64,
            u64,
            *mut FSP_FSCTL_FILE_INFO,
        ) -> NTSTATUS,
    >,
    pub SetFileSize: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            u64,
            BOOLEAN,
            *mut FSP_FSCTL_FILE_INFO,
        ) -> NTSTATUS,
    >,
    pub CanDelete:
        Option<unsafe extern "C" fn(*mut FSP_FILE_SYSTEM, *mut c_void, *mut u16) -> NTSTATUS>,
    pub Rename: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut u16,
            *mut u16,
            BOOLEAN,
        ) -> NTSTATUS,
    >,
    pub GetSecurity: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut c_void,
            *mut usize,
        ) -> NTSTATUS,
    >,
    pub SetSecurity: Option<
        unsafe extern "C" fn(*mut FSP_FILE_SYSTEM, *mut c_void, u32, *mut c_void) -> NTSTATUS,
    >,
    pub ReadDirectory: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut u16,
            *mut u16,
            *mut c_void,
            u32,
            *mut u32,
        ) -> NTSTATUS,
    >,
    pub ResolveReparsePoints: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut u16,
            u32,
            BOOLEAN,
            *mut c_void,
            *mut c_void,
            *mut usize,
        ) -> NTSTATUS,
    >,
    pub GetReparsePoint: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut u16,
            *mut c_void,
            *mut usize,
        ) -> NTSTATUS,
    >,
    pub SetReparsePoint: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut u16,
            *mut c_void,
            usize,
        ) -> NTSTATUS,
    >,
    pub DeleteReparsePoint: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut u16,
            *mut c_void,
            usize,
        ) -> NTSTATUS,
    >,
    pub GetStreamInfo: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut c_void,
            u32,
            *mut u32,
        ) -> NTSTATUS,
    >,
    pub GetDirInfoByName: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut u16,
            *mut FSP_FSCTL_DIR_INFO,
        ) -> NTSTATUS,
    >,
    pub Control: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            u32,
            *mut c_void,
            u32,
            *mut c_void,
            u32,
            *mut u32,
        ) -> NTSTATUS,
    >,
    pub SetDelete: Option<
        unsafe extern "C" fn(*mut FSP_FILE_SYSTEM, *mut c_void, *mut u16, BOOLEAN) -> NTSTATUS,
    >,
    pub CreateEx: Option<CreateExCallback>,
    pub OverwriteEx: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            u32,
            BOOLEAN,
            u64,
            *mut c_void,
            u32,
            *mut FSP_FSCTL_FILE_INFO,
        ) -> NTSTATUS,
    >,
    pub GetEa: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut c_void,
            u32,
            *mut u32,
        ) -> NTSTATUS,
    >,
    pub SetEa: Option<
        unsafe extern "C" fn(
            *mut FSP_FILE_SYSTEM,
            *mut c_void,
            *mut c_void,
            u32,
            *mut FSP_FSCTL_FILE_INFO,
        ) -> NTSTATUS,
    >,
    pub Obsolete0: Option<unsafe extern "C" fn() -> NTSTATUS>,
    pub DispatcherStopped: Option<unsafe extern "C" fn(*mut FSP_FILE_SYSTEM, BOOLEAN)>,
    pub Reserved: [Option<unsafe extern "C" fn() -> NTSTATUS>; 31],
}
extern "C" {
    pub(crate) fn FspFileSystemCreate(
        DevicePath: *mut u16,
        VolumeParams: *const FSP_FSCTL_VOLUME_PARAMS,
        Interface: *const FSP_FILE_SYSTEM_INTERFACE,
        PFileSystem: *mut *mut FSP_FILE_SYSTEM,
    ) -> NTSTATUS;
    pub(crate) fn FspFileSystemDelete(FileSystem: *mut FSP_FILE_SYSTEM);
    #[cfg(not(feature = "session-drive"))]
    pub(crate) fn FspFileSystemSetMountPoint(
        FileSystem: *mut FSP_FILE_SYSTEM,
        MountPoint: *mut u16,
    ) -> NTSTATUS;
    #[cfg(not(feature = "session-drive"))]
    pub(crate) fn FspFileSystemRemoveMountPoint(FileSystem: *mut FSP_FILE_SYSTEM);
    pub(crate) fn FspFileSystemStartDispatcher(
        FileSystem: *mut FSP_FILE_SYSTEM,
        ThreadCount: u32,
    ) -> NTSTATUS;
    pub(crate) fn FspFileSystemStopDispatcher(FileSystem: *mut FSP_FILE_SYSTEM);
}
extern "system" {
    pub(crate) fn GetLogicalDrives() -> u32;
    pub(crate) fn QueryDosDeviceW(name: *const u16, target: *mut u16, length: u32) -> u32;
}

// This x64 interface is confined to the isolated drive experiment. No other
// native object operations, inheritance, permanent names or global names.
#[cfg(feature = "session-drive")]
#[repr(C)]
pub(crate) struct UNICODE_STRING {
    pub Length: u16,
    pub MaximumLength: u16,
    pub Buffer: *mut u16,
}

#[cfg(feature = "session-drive")]
#[repr(C)]
pub(crate) struct OBJECT_ATTRIBUTES {
    pub Length: u32,
    pub RootDirectory: *mut c_void,
    pub ObjectName: *mut UNICODE_STRING,
    pub Attributes: u32,
    pub SecurityDescriptor: *mut c_void,
    pub SecurityQualityOfService: *mut c_void,
}

#[cfg(feature = "session-drive")]
const _: () = {
    assert!(std::mem::size_of::<UNICODE_STRING>() == 16);
    assert!(std::mem::offset_of!(UNICODE_STRING, Buffer) == 8);
    assert!(std::mem::size_of::<OBJECT_ATTRIBUTES>() == 48);
    assert!(std::mem::offset_of!(OBJECT_ATTRIBUTES, ObjectName) == 16);
    assert!(std::mem::offset_of!(OBJECT_ATTRIBUTES, Attributes) == 24);
};

#[cfg(feature = "session-drive")]
#[link(name = "ntdll")]
extern "system" {
    pub(crate) fn NtCreateSymbolicLinkObject(
        link: *mut *mut c_void,
        access: u32,
        attributes: *mut OBJECT_ATTRIBUTES,
        target: *const UNICODE_STRING,
    ) -> NTSTATUS;
}

type CreateExCallback = unsafe extern "C" fn(
    *mut FSP_FILE_SYSTEM,
    *mut u16,
    u32,
    u32,
    u32,
    *mut c_void,
    u64,
    *mut c_void,
    u32,
    BOOLEAN,
    *mut *mut c_void,
    *mut FSP_FSCTL_FILE_INFO,
) -> NTSTATUS;
